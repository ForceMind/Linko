//! Actions only. No hardware, microphone capture or system device registration.
use anyhow::{ensure, Context, Result};
use peerglide_desktop::microphone_pipe;
use peerglide_protocol::audio::{Frame, SAMPLES};
use peerglide_transport::{audio::microphone, Identity};
use std::{num::NonZeroU64, time::Duration};

#[tokio::main]
async fn main() -> Result<()> {
    exercise(false).await?;
    exercise(true).await
}

async fn exercise(disconnect: bool) -> Result<()> {
    let local = Identity::generate()?;
    let peer = Identity::generate()?;
    let bind = "127.0.0.1:0".parse()?;
    let sender = microphone::endpoint(bind, &peer, &local.certificate)?;
    let listener = microphone::endpoint(bind, &local, &peer.certificate)?;
    let duration = Duration::from_secs(10);
    let (mut capture, playback) = tokio::try_join!(
        async {
            let target = listener.local_addr()?;
            let client = sender.connect(target, "peerglide.local")?.await?;
            microphone::open(&client, &local.certificate, duration).await
        },
        async {
            let server = listener.accept().await.context("no microphone")?.await?;
            microphone::accept(&server, &peer.certificate, duration).await
        },
    )?;
    let generation = NonZeroU64::new(1).unwrap();
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    let stop = async {
        if disconnect {
            std::future::pending().await
        } else {
            cancelled.await.map_err(std::io::Error::other)
        }
    };
    let route = microphone_pipe::after_consent(playback, generation, stop);
    let send = async {
        for sequence in 1..=80 {
            ensure!(capture.send(&Frame {
                sequence,
                samples: [37; SAMPLES],
            })?);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if disconnect {
            capture.stop();
        } else {
            cancel.send(()).unwrap();
        }
        Ok::<_, anyhow::Error>(())
    };
    let (result, sent) = tokio::join!(route, send);
    sent?;
    if disconnect {
        let err = result.expect_err("playout survived a disconnected source");
        ensure!(
            err.downcast_ref::<quinn::ConnectionError>().is_some()
                || err.to_string() == "audio session closed"
        );
        println!("Microphone route ended after remote disconnect.");
    } else {
        ensure!(result? > 1, "no continuous endpoint receipts");
        println!("Authenticated PCM, isolated host read and local stop passed.");
    }
    Ok(())
}
