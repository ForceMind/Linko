//! One local playback owner for an explicitly authorized set of audio sources.
use anyhow::{Context, Result};
use peerglide_core::{
    audio_mix::{Mix, Source, MAX_SOURCES},
    audio_playout::{Frame, SAMPLES},
};
use peerglide_transport::audio::{PlaybackListener, Session};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::JoinSet, time::Instant};

const PERIOD: Duration = Duration::from_millis(5);
const SOURCE_QUEUE: usize = 4;

#[cfg(any(windows, target_os = "macos"))]
pub(super) async fn run(
    identity: &std::path::Path,
    certificates: &[std::path::PathBuf],
    bind: std::net::SocketAddr,
    device: Option<&str>,
    volume: u8,
    duration: Duration,
) -> Result<()> {
    use peerglide_transport::{self as transport, Identity};
    anyhow::ensure!(
        (1..=MAX_SOURCES).contains(&certificates.len()),
        "expected one to four audio sources"
    );
    let identity_path = identity;
    let identity = Identity::load(identity_path)?;
    let peers = certificates
        .iter()
        .map(|path| transport::read_certificate(path))
        .collect::<Result<Vec<_>>>()?;
    let pins = crate::reconnect::SessionPins::mix(
        identity_path,
        &identity.certificate,
        certificates,
        &peers,
    )?;
    let listener = PlaybackListener::bind(bind, &identity, peers)?;
    println!(
        "Waiting for authenticated audio sources on {}.",
        listener.local_addr()?
    );
    let mut player = None;
    let stop = tokio::signal::ctrl_c();
    let result = drive(&listener, &pins, duration, stop, |samples| {
        if let Some(samples) = samples {
            if player.is_none() {
                player = Some(super::audio_playback::open_player(device)?);
            }
            if let Some(player) = player.as_mut() {
                player.submit(samples, volume)?;
            }
        } else if let Some(mut player) = player.take() {
            player.stop().context("local audio output cleanup failed")?;
        }
        Ok(())
    })
    .await;
    listener.close();
    if let Some(mut player) = player {
        player.stop().context("local audio output cleanup failed")?;
    }
    result
}

struct BufferedSource {
    source: Source,
    frames: mpsc::Receiver<Frame>,
}

struct LiveSource {
    session: Arc<Session>,
    buffer: BufferedSource,
}

impl LiveSource {
    fn drain(&mut self, mix: &mut Mix) -> bool {
        // A closed connection can still have both queued and prefetched
        // samples while its receive task waits to be scheduled.
        if self.session.check_playback().is_err() {
            mix.stop(self.buffer.source);
            return false;
        }
        self.buffer.drain(mix);
        true
    }
}

impl BufferedSource {
    fn drain(&mut self, mix: &mut Mix) {
        for _ in 0..SOURCE_QUEUE {
            let Ok(frame) = self.frames.try_recv() else {
                break;
            };
            mix.push(self.source, frame);
        }
    }
}

async fn checked_source(
    listener: &PlaybackListener,
    pins: &crate::reconnect::SessionPins,
    remaining: Duration,
) -> Result<Option<(usize, peerglide_transport::audio::Session)>> {
    let Ok((slot, session)) = listener.accept(remaining).await else {
        return Ok(None);
    };
    // Check inside the pending accept so existing sources can keep rendering.
    // A closed connection only retires that peer. Revocation stops the mix.
    pins.check().await?;
    Ok(session.check_playback().is_ok().then_some((slot, session)))
}

async fn drive<F>(
    listener: &PlaybackListener,
    pins: &crate::reconnect::SessionPins,
    duration: Duration,
    stop: F,
    mut submit: impl FnMut(Option<&[i16; SAMPLES]>) -> Result<()>,
) -> Result<()>
where
    F: Future<Output = std::io::Result<()>>,
{
    let mut mix = Mix::default();
    let mut workers: JoinSet<(usize, Source)> = JoinSet::new();
    let mut sources: [Option<LiveSource>; MAX_SOURCES] = Default::default();
    let mut tick = tokio::time::interval(PERIOD);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let deadline = Instant::now() + duration;
    let incoming = checked_source(listener, pins, duration);
    let mut output = [0; SAMPLES];
    let mut playing = false;
    let stop = pins.stop_on(stop);
    tokio::pin!(incoming, stop);
    loop {
        tokio::select! {
            biased;
            result = &mut stop => return result.map_err(Into::into),
            _ = tokio::time::sleep_until(deadline) => return Ok(()),
            closed = workers.join_next(), if !workers.is_empty() => {
                let (slot, source) = closed.context("audio source disappeared")??;
                // A late join must not remove a replacement in the same slot.
                if mix.stop(source) {
                    sources[slot] = None;
                }
                if playing && sources.iter().all(Option::is_none) {
                    playing = false;
                    submit(None)?;
                }
            }
            _ = tick.tick(), if !workers.is_empty() => {
                for slot in &mut sources {
                    if slot.as_mut().is_some_and(|source| !source.drain(&mut mix)) {
                        *slot = None;
                    }
                }
                if sources.iter().all(Option::is_none) {
                    if playing {
                        playing = false;
                        submit(None)?;
                    }
                    continue;
                }
                playing |= mix.render(&mut output);
                if playing {
                    submit(Some(&output))?;
                }
            }
            accepted = &mut incoming => {
                if let Some((slot, session)) = accepted? {
                    if let Some(source) = mix.start(slot) {
                        let (send, frames) = mpsc::channel(SOURCE_QUEUE);
                        let session = Arc::new(session);
                        sources[slot] = Some(LiveSource {
                            session: session.clone(),
                            buffer: BufferedSource { source, frames },
                        });
                        workers.spawn(async move {
                            while let Ok(frame) = session.receive().await {
                                if let Err(mpsc::error::TrySendError::Closed(_)) = send.try_send(frame) {
                                    break;
                                }
                            }
                            (slot, source)
                        });
                    }
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                incoming.set(checked_source(listener, pins, remaining));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerglide_transport::{audio, Identity};
    use tokio::sync::oneshot;

    #[test]
    fn full_source_queue_preserves_space_for_the_other_source() {
        let mut mix = Mix::default();
        let (left_send, left_frames) = mpsc::channel(SOURCE_QUEUE);
        let (right_send, right_frames) = mpsc::channel(SOURCE_QUEUE);
        let mut left = BufferedSource {
            source: mix.start(0).unwrap(),
            frames: left_frames,
        };
        let mut right = BufferedSource {
            source: mix.start(1).unwrap(),
            frames: right_frames,
        };
        for sequence in 1..=SOURCE_QUEUE as u64 {
            assert!(left_send
                .try_send(Frame {
                    sequence,
                    samples: [7; SAMPLES]
                })
                .is_ok());
        }
        assert!(left_send
            .try_send(Frame {
                sequence: 5,
                samples: [9; SAMPLES]
            })
            .is_err());
        for sequence in 1..=3 {
            assert!(right_send
                .try_send(Frame {
                    sequence,
                    samples: [5; SAMPLES]
                })
                .is_ok());
        }
        left.drain(&mut mix);
        right.drain(&mut mix);
        let mut output = [0; SAMPLES];
        assert!(mix.render(&mut output));
        assert_eq!(output, [12; SAMPLES]);
    }

    #[tokio::test]
    async fn closed_source_cannot_contribute_queued_audio_before_worker_join() -> Result<()> {
        let sink = Identity::generate()?;
        let left = Identity::generate()?;
        let right = Identity::generate()?;
        let bind = "127.0.0.1:0".parse()?;
        let listener = PlaybackListener::bind(
            bind,
            &sink,
            vec![left.certificate.clone(), right.certificate.clone()],
        )?;
        let duration = Duration::from_secs(10);
        let mut mix = Mix::default();
        let mut sources = Vec::new();
        for (identity, sample) in [(left, 7), (right, 5)] {
            let endpoint = audio::endpoint(bind, &identity, &sink.certificate)?;
            let connect = async {
                let connection = endpoint
                    .connect(listener.local_addr()?, "peerglide.local")?
                    .await?;
                audio::open(
                    &connection,
                    &sink.certificate,
                    audio::Direction::Send,
                    duration,
                )
                .await
            };
            let ((slot, incoming), mut outgoing) =
                tokio::try_join!(listener.accept(duration), connect)?;
            let (send, frames) = mpsc::channel(SOURCE_QUEUE);
            let mut buffered = LiveSource {
                session: Arc::new(incoming),
                buffer: BufferedSource {
                    source: mix.start(slot).unwrap(),
                    frames,
                },
            };
            for sequence in 1..=4 {
                assert!(outgoing.send(&Frame {
                    sequence,
                    samples: [sample; SAMPLES]
                })?);
                assert!(send.try_send(buffered.session.receive().await?).is_ok());
                if sequence == 3 {
                    assert!(buffered.drain(&mut mix));
                }
                tokio::time::sleep(PERIOD).await;
            }
            sources.push((endpoint, outgoing, send, buffered));
        }
        let mut output = [0; SAMPLES];
        assert!(mix.render(&mut output));
        assert!(output == [12; SAMPLES]);
        sources[0].1.stop();
        tokio::time::timeout(Duration::from_secs(3), async {
            while sources[0].3.session.check_playback().is_ok() {
                tokio::time::sleep(PERIOD).await;
            }
        })
        .await?;
        // Keep both queues alive to model a receive task that has not exited yet.
        assert!(!sources[0].3.drain(&mut mix));
        assert!(sources[1].3.drain(&mut mix));
        for _ in 2..=4 {
            assert!(mix.render(&mut output));
            assert!(output == [5; SAMPLES], "closed source survived in the mix");
        }
        Ok(())
    }

    #[tokio::test]
    async fn replacing_another_enrolled_source_stops_active_mix() -> Result<()> {
        let source = Identity::generate()?;
        let other = Identity::generate()?;
        let (dir, sink, _) = crate::reconnect::test_session_pins(&source.certificate)?;
        let paths = [dir.0.join("peer.der"), dir.0.join("other.der")];
        std::fs::write(&paths[1], &other.certificate)?;
        let peers = vec![source.certificate.clone(), other.certificate];
        let pins = crate::reconnect::SessionPins::mix(&dir.0, &sink.certificate, &paths, &peers)?;
        let bind = "127.0.0.1:0".parse()?;
        let listener = PlaybackListener::bind(bind, &sink, peers)?;
        let duration = Duration::from_secs(10);
        let (played, heard) = oneshot::channel();
        let mut played = Some(played);
        let receiver = drive(
            &listener,
            &pins,
            duration,
            std::future::pending(),
            |samples| {
                if samples == Some(&[33; SAMPLES]) {
                    if let Some(played) = played.take() {
                        let _ = played.send(());
                    }
                }
                Ok(())
            },
        );
        let sender = async {
            let endpoint = audio::endpoint(bind, &source, &sink.certificate)?;
            let connection = endpoint
                .connect(listener.local_addr()?, "peerglide.local")?
                .await?;
            let mut session = audio::open(
                &connection,
                &sink.certificate,
                audio::Direction::Send,
                duration,
            )
            .await?;
            assert!(session.send(&Frame {
                sequence: 1,
                samples: [33; SAMPLES]
            })?);
            heard.await?;
            std::fs::write(&paths[1], &source.certificate)?;
            connection.closed().await;
            Ok::<_, anyhow::Error>(())
        };
        let (result, sent) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(receiver, sender)
        })
        .await?;
        sent?;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("identity files changed"));
        Ok(())
    }

    #[tokio::test]
    async fn mix_driver_delivers_authenticated_audio_and_retires_the_last_output() -> Result<()> {
        let source = Identity::generate()?;
        let (_dir, sink, pins) = crate::reconnect::test_session_pins(&source.certificate)?;
        let bind = "127.0.0.1:0".parse()?;
        let listener = PlaybackListener::bind(bind, &sink, vec![source.certificate.clone()])?;
        let address = listener.local_addr()?;
        let duration = Duration::from_secs(5);
        let (played, heard) = oneshot::channel();
        let (stopped, stop) = oneshot::channel();
        let mut played = Some(played);
        let mut stopped = Some(stopped);
        let receiver = drive(
            &listener,
            &pins,
            duration,
            async {
                stop.await
                    .map_err(|_| std::io::Error::other("audio fixture ended"))
            },
            |samples| {
                if let Some(samples) = samples {
                    if *samples == [33; SAMPLES] {
                        if let Some(played) = played.take() {
                            let _ = played.send(());
                        }
                    }
                } else if let Some(stopped) = stopped.take() {
                    let _ = stopped.send(());
                }
                Ok(())
            },
        );
        let sender = async {
            let endpoint = audio::endpoint(bind, &source, &sink.certificate)?;
            let connection = endpoint.connect(address, "peerglide.local")?.await?;
            let mut session = audio::open(
                &connection,
                &sink.certificate,
                audio::Direction::Send,
                duration,
            )
            .await?;
            assert!(session.send(&Frame {
                sequence: 1,
                samples: [33; SAMPLES]
            })?);
            heard.await?;
            session.stop();
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(duration, async { tokio::try_join!(receiver, sender) }).await??;
        assert!(played.is_none() && stopped.is_none());
        Ok(())
    }
}
