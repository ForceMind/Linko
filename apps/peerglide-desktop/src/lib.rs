//! Audio workers shared by the desktop process and local device adapters.
pub mod microphone_pipe;

use anyhow::{Context, Result};
use peerglide_core::audio_playout::{Buffer, Playout, SAMPLES};
use peerglide_platform::virtual_microphone::{Producer, Submission};
use peerglide_transport::audio;
use std::{future::Future, time::Duration};

const PERIOD: Duration = Duration::from_millis(5);

/// Own both ends of the route on the worker side. The device adapter supplies
/// a fresh producer only after explicit local virtual output consent. Its
/// supervisor resolves stop on unpair, permission withdrawal or local exit.
pub async fn virtual_microphone(
    session: audio::Session,
    mut output: Producer,
    stop: impl Future<Output = std::io::Result<()>>,
) -> Result<()> {
    session.check_microphone_playback()?;
    drive(&session, stop, |samples| match output.submit(samples) {
        Submission::Queued => Ok(true),
        Submission::Full => Ok(false),
        Submission::Removed => anyhow::bail!("virtual microphone removed"),
    })
    .await
}

pub async fn drive<F>(
    session: &audio::Session,
    stop: F,
    mut submit: impl FnMut(&[i16; SAMPLES]) -> Result<bool>,
) -> Result<()>
where
    F: Future<Output = std::io::Result<()>>,
{
    let mut buffer = Buffer::default();
    let epoch = buffer
        .start()
        .context("audio output generation exhausted")?;
    let mut output = [0; SAMPLES];
    let mut started = false;
    let mut tick = tokio::time::interval(PERIOD);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let incoming = session.receive();
    tokio::pin!(stop);
    tokio::pin!(incoming);
    loop {
        tokio::select! {
            biased;
            result = &mut stop => {
                buffer.stop();
                return result.map_err(Into::into);
            }
            _ = tick.tick() => {
                let playout = buffer.render(epoch, &mut output);
                started |= playout == Playout::Audio;
                if started {
                    session.check_playback()?;
                    submit(&output)?;
                }
            }
            frame = &mut incoming => {
                let frame = frame?;
                buffer.push(epoch, frame);
                incoming.set(session.receive());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerglide_platform::virtual_microphone::open_after_consent;
    use peerglide_protocol::audio::Frame;
    use peerglide_transport::{audio::microphone, Identity};
    use tokio::sync::oneshot;

    enum End {
        Stop,
        Disconnect,
        Remove,
    }

    async fn exercise(end: End) -> Result<()> {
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
        let (producer, mut device) = open_after_consent();
        let (stop, stopped) = oneshot::channel::<()>();
        let worker = tokio::spawn(virtual_microphone(playback, producer, async {
            stopped
                .await
                .map_err(|_| std::io::Error::other("owner exited"))
        }));
        assert!(capture.send(&Frame {
            sequence: 1,
            samples: [37; SAMPLES],
        })?);
        // Leave the rest of the first frame unread to check retirement.
        let mut pair = [0; 2];
        while pair == [0; 2] {
            tokio::time::sleep(PERIOD).await;
            device.read(&mut pair);
        }
        assert_eq!(pair, [37; 2]);
        match end {
            End::Stop => {
                stop.send(()).unwrap();
                worker.await??;
            }
            End::Disconnect => {
                capture.stop();
                assert!(worker.await?.is_err());
            }
            End::Remove => {
                drop(device);
                let error = worker.await?.unwrap_err();
                assert!(error.to_string().contains("virtual microphone removed"));
                return Ok(());
            }
        }
        device.read(&mut pair);
        assert_eq!(pair, [0; 2]);
        Ok(())
    }

    #[tokio::test]
    async fn microphone_route_retires_on_stop_disconnect_and_device_removal() -> Result<()> {
        for end in [End::Stop, End::Disconnect, End::Remove] {
            tokio::time::timeout(Duration::from_secs(5), exercise(end)).await??;
        }
        Ok(())
    }
}
