//! Copy-only hover on a fresh layout sidecar. This never authorizes delivery.
//! An accepted hover and a matching local release merely allow the normal
//! data offer, consent and integrity checks to begin.
use crate::{
    layout_binding::Binding,
    layout_reservation::{require_end, require_first, verify_sidecar},
};
use anyhow::{ensure, Result};
use quinn::{Connection, RecvStream, SendStream};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::{timeout_at, Instant};

const LIFETIME: Duration = Duration::from_secs(5);
const LABEL: &[u8] = b"EXPORTER-Linko-Copy-Intent-v1";
const HOVER: u8 = 1;
const READY: u8 = 2;
const RELEASE: u8 = 3;
const CONFIRMED: u8 = 4;

pub mod deferred;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Format {
    File = 1,
    Text = 2,
    Png = 3,
}

/// A local snapshot, never transmitted. The owner cancels its pending future
/// on leaving the edge, losing focus, a changed layout or withdrawn consent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Hover {
    pub format: Format,
    pub drag_generation: u64,
    pub layout_generation: u64,
}

struct Channel {
    link: Connection,
    input: Connection,
    deadline: Instant,
    key: [u8; 32],
    hover: Hover,
}

impl Channel {
    fn copy_id(&self) -> [u8; 16] {
        let hash = blake3::keyed_hash(&self.key, b"copy offer");
        let mut id = [0; 16];
        id.copy_from_slice(&hash.as_bytes()[..16]);
        id
    }

    fn new(link: Connection, input: &Connection, pin: &[u8], hover: Hover) -> Result<Self> {
        ensure!(hover.drag_generation != 0 && hover.layout_generation != 0);
        verify_sidecar(&link, pin)?;
        let proof = Binding::from_v5(input, pin)?.proof();
        let mut key = [0; 32];
        link.export_keying_material(&mut key, LABEL, &proof)
            .map_err(|_| anyhow::anyhow!("copy intent binding unavailable"))?;
        Ok(Self {
            link,
            input: input.clone(),
            deadline: Instant::now() + LIFETIME,
            key,
            hover,
        })
    }

    fn record(&self, step: u8) -> [u8; 39] {
        let mut record = [0; 39];
        record[..5].copy_from_slice(b"PGDI\x01");
        record[5] = self.hover.format as u8;
        record[6] = step;
        let tag = blake3::keyed_hash(&self.key, &record[..7]);
        record[7..].copy_from_slice(tag.as_bytes());
        record
    }

    fn check(&self, current: Hover) -> Result<()> {
        ensure!(self.hover == current && Instant::now() < self.deadline);
        ensure!(self.input.close_reason().is_none());
        ensure!(self.link.close_reason().is_none());
        Ok(())
    }

    async fn expect(&self, rx: &mut RecvStream, step: u8) -> Result<()> {
        let mut bytes = [0; 39];
        rx.read_exact(&mut bytes).await?;
        ensure!(bytes == self.record(step), "stale or invalid copy intent");
        self.check(self.hover)
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.link.close(0u8.into(), b"copy intent ended");
    }
}

pub struct Pending {
    channel: Channel,
    tx: SendStream,
    rx: RecvStream,
}

/// Keep both sidecars alive until the ordinary copy offer takes over.
/// The correlation value is not a verified transfer receipt.
pub struct Released {
    channel: Channel,
    source: bool,
}

impl Released {
    pub fn correlation(&self, current: Hover) -> Result<[u8; 16]> {
        self.channel.check(current)?;
        Ok(self.channel.copy_id())
    }

    pub(crate) fn file_id(&self, current: Hover, pin: &[u8], source: bool) -> Result<[u8; 16]> {
        ensure!(current.format == Format::File && self.source == source);
        crate::verify_peer(&self.channel.input, pin)?;
        self.correlation(current)
    }
}

/// Call only for a copy-compatible format explicitly armed at the source.
pub async fn announce(
    link: Connection,
    input: &Connection,
    pin: &[u8],
    hover: Hover,
) -> Result<Pending> {
    let channel = Channel::new(link, input, pin, hover)?;
    negotiate(channel).await
}

async fn negotiate(channel: Channel) -> Result<Pending> {
    let exchange = async {
        let (mut tx, mut rx) = channel.link.open_bi().await?;
        require_first(&tx, &rx)?;
        tx.write_all(&channel.record(HOVER)).await?;
        channel.expect(&mut rx, READY).await?;
        Ok::<_, anyhow::Error>((tx, rx))
    };
    let (tx, rx) = tokio::select! {
        biased;
        _ = channel.input.closed() => anyhow::bail!("input ended"),
        result = timeout_at(channel.deadline, exchange) => result??,
    };
    Ok(Pending { channel, tx, rx })
}

/// The local owner drops the receiver on early button-up or leaving the edge.
/// Only a peer READY produces a one-shot release handle. Never queue a release
/// while negotiating or carry it across a reconnect.
pub async fn track_hover(
    link: Connection,
    input: &Connection,
    pin: &[u8],
    hover: Hover,
    mut ready: oneshot::Sender<oneshot::Sender<Hover>>,
) -> Result<Released> {
    let channel = Channel::new(link, input, pin, hover)?;
    let pending = tokio::select! {
        biased;
        _ = ready.closed() => anyhow::bail!("hover cancelled before readiness"),
        result = negotiate(channel) => result?,
    };
    let (release, dropped) = oneshot::channel();
    ready
        .send(release)
        .map_err(|_| anyhow::anyhow!("hover ended"))?;
    let current = tokio::select! {
        biased;
        _ = pending.channel.input.closed() => anyhow::bail!("input ended"),
        _ = pending.channel.link.closed() => anyhow::bail!("target ended"),
        result = timeout_at(pending.channel.deadline, dropped) => result??,
    };
    pending.release(current).await
}

impl Pending {
    /// Consume once, only on an actual local copy drop. Cancellation drops
    /// the pending object without sending a release.
    pub async fn release(mut self, current: Hover) -> Result<Released> {
        let channel = &self.channel;
        channel.check(current)?;
        let finish = async {
            self.tx.write_all(&channel.record(RELEASE)).await?;
            self.tx.finish()?;
            channel.expect(&mut self.rx, CONFIRMED).await?;
            require_end(&mut self.rx).await?;
            channel.check(current)
        };
        tokio::select! {
            biased;
            _ = channel.input.closed() => anyhow::bail!("input ended"),
            result = timeout_at(channel.deadline, finish) => result??,
        }
        Ok(Released {
            channel: self.channel,
            source: true,
        })
    }
}

/// The receiver must opt into the expected format independently. Recheck
/// the local selection after release before acknowledging it.
pub async fn await_drop(
    link: Connection,
    input: &Connection,
    pin: &[u8],
    expected: Hover,
    current: impl FnOnce() -> Option<Hover>,
) -> Result<Released> {
    await_registered_drop(link, input, pin, expected, current, |_| async { Ok(()) }).await
}

/// The GUI must install its file correlation before the other machine can
/// receive CONFIRMED and race a file offer against the local worker pipe.
pub async fn await_registered_drop<F: std::future::Future<Output = Result<()>>>(
    link: Connection,
    input: &Connection,
    pin: &[u8],
    expected: Hover,
    current: impl FnOnce() -> Option<Hover>,
    register: impl FnOnce([u8; 16]) -> F,
) -> Result<Released> {
    let channel = Channel::new(link, input, pin, expected)?;
    let exchange = async {
        let (mut tx, mut rx) = channel.link.accept_bi().await?;
        require_first(&tx, &rx)?;
        channel.expect(&mut rx, HOVER).await?;
        tx.write_all(&channel.record(READY)).await?;
        channel.expect(&mut rx, RELEASE).await?;
        require_end(&mut rx).await?;
        register(channel.copy_id()).await?;
        ensure!(current() == Some(expected), "drop target changed");
        channel.check(expected)?;
        tx.write_all(&channel.record(CONFIRMED)).await?;
        tx.finish()?;
        channel.check(expected)
    };
    tokio::select! {
        biased;
        _ = input.closed() => anyhow::bail!("input ended"),
        result = timeout_at(channel.deadline, exchange) => result??,
    }
    Ok(Released {
        channel,
        source: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{layout_reservation, Identity};
    use quinn::Endpoint;
    use std::future::IntoFuture;

    async fn pair(client: &Endpoint, server: &Endpoint) -> Result<(Connection, Connection)> {
        let connecting = client.connect(server.local_addr()?, "peerglide.local")?;
        let incoming = server.accept().await.unwrap();
        let (a, b) = tokio::try_join!(connecting, incoming.into_future())?;
        Ok((a, b))
    }

    #[tokio::test]
    async fn promise_requires_own_lease_and_os_drop_and_keeps_old_peers_ordinary() -> Result<()> {
        let a = Identity::generate()?;
        let b = Identity::generate()?;
        let bind = "127.0.0.1:0".parse()?;
        let left = crate::endpoint(bind, &a, &b.certificate)?;
        let right = crate::endpoint(bind, &b, &a.certificate)?;
        let src = layout_reservation::endpoint(bind, &a, &b.certificate)?;
        let dst = layout_reservation::endpoint(bind, &b, &a.certificate)?;
        let hover = Hover {
            format: Format::File,
            drag_generation: 1,
            layout_generation: 2,
        };
        for case in [
            "copy",
            "legacy",
            "old-target",
            "denied",
            "cancel",
            "disconnect",
            "withdrawn",
        ] {
            let (input, peer) = pair(&left, &right).await?;
            let (x, y) = pair(&src, &dst).await?;
            let send = async {
                if case == "legacy" {
                    return announce(x, &input, &b.certificate, hover)
                        .await?
                        .release(hover)
                        .await;
                }
                match deferred::announce(
                    x,
                    &input,
                    &b.certificate,
                    hover,
                    "报告 😀.tar.gz",
                    || case != "withdrawn",
                )
                .await?
                {
                    deferred::Offer::Ordinary(pending) => {
                        ensure!(case == "old-target");
                        pending.release(hover).await
                    }
                    deferred::Offer::Deferred(proposal) => {
                        let reserved = proposal.reserve(42).await?;
                        let claimed = reserved.confirm().await?;
                        if case == "disconnect" {
                            input.close(0u8.into(), b"stop");
                        }
                        claimed.release(hover).await
                    }
                }
            };
            let id = std::cell::Cell::new(None);
            let receive = async {
                if case == "old-target" {
                    return await_drop(y, &peer, &a.certificate, hover, || Some(hover)).await;
                }
                deferred::receive(
                    y,
                    &peer,
                    &a.certificate,
                    hover,
                    |copy, name| {
                        assert_eq!(name, "报告 😀.tar.gz");
                        id.set(Some(copy));
                        std::future::ready(Ok(()))
                    },
                    |lease| {
                        ensure!(lease == 42 && id.get().is_some());
                        Ok(async {
                            ensure!(case != "denied");
                            Ok(())
                        })
                    },
                    |copy, promised| {
                        let matches =
                            promised == (case != "legacy") && id.get() == promised.then_some(copy);
                        async move {
                            ensure!(matches && case != "cancel");
                            Ok(())
                        }
                    },
                )
                .await
            };
            let (sent, received) = tokio::join!(send, receive);
            if case == "withdrawn" {
                assert!(id.get().is_none());
            }
            if matches!(case, "denied" | "cancel" | "disconnect" | "withdrawn") {
                ensure!(sent.is_err() && received.is_err());
            } else {
                let (sent, received) = (sent?, received?);
                assert_eq!(sent.correlation(hover)?, received.correlation(hover)?);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn live_hover_requires_ready_and_cancels_on_either_side() -> Result<()> {
        let a = Identity::generate()?;
        let b = Identity::generate()?;
        let bind = "127.0.0.1:0".parse()?;
        let left = crate::endpoint(bind, &a, &b.certificate)?;
        let right = crate::endpoint(bind, &b, &a.certificate)?;
        let src = layout_reservation::endpoint(bind, &a, &b.certificate)?;
        let dst = layout_reservation::endpoint(bind, &b, &a.certificate)?;
        let hover = Hover {
            format: Format::File,
            drag_generation: 1,
            layout_generation: 2,
        };
        for case in ["early", "leave", "target", "input", "layout"] {
            let (input, peer) = pair(&left, &right).await?;
            let (x, y) = pair(&src, &dst).await?;
            let (notify, ready) = oneshot::channel();
            let source = track_hover(x, &input, &b.certificate, hover, notify);
            let target = await_drop(y.clone(), &peer, &a.certificate, hover, || Some(hover));
            let owner = async {
                if case == "early" {
                    drop(ready);
                    return Ok::<_, anyhow::Error>(());
                }
                let mut release = ready.await?;
                match case {
                    "leave" => drop(release),
                    "target" => {
                        y.close(0u8.into(), b"cancel");
                        tokio::time::timeout(LIFETIME, release.closed()).await?;
                    }
                    "input" => {
                        input.close(0u8.into(), b"stop");
                        tokio::time::timeout(LIFETIME, release.closed()).await?;
                    }
                    _ => {
                        let mut changed = hover;
                        changed.layout_generation += 1;
                        ensure!(release.send(changed).is_ok());
                    }
                }
                Ok(())
            };
            let (sent, received, local) = tokio::join!(source, target, owner);
            local?;
            ensure!(sent.is_err() && received.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn copy_intent_requires_matching_input_release_format_and_live_layout() -> Result<()> {
        let a = Identity::generate()?;
        let b = Identity::generate()?;
        let bind = "127.0.0.1:0".parse()?;
        let left = crate::endpoint(bind, &a, &b.certificate)?;
        let right = crate::endpoint(bind, &b, &a.certificate)?;
        let src = layout_reservation::endpoint(bind, &a, &b.certificate)?;
        let dst = layout_reservation::endpoint(bind, &b, &a.certificate)?;
        let (input, peer) = pair(&left, &right).await?;
        let (_other, stale) = pair(&left, &right).await?;
        for format in [Format::File, Format::Text, Format::Png] {
            let hover = Hover {
                format,
                drag_generation: 1,
                layout_generation: 2,
            };
            let mut changed = hover;
            changed.layout_generation += 1;
            let (x, y) = pair(&src, &dst).await?;
            let send = async {
                let pending = announce(x, &input, &b.certificate, hover).await?;
                pending.release(hover).await
            };
            let (register, registered) = oneshot::channel();
            let receive = await_registered_drop(
                y,
                &peer,
                &a.certificate,
                hover,
                || Some(hover),
                |id| async move {
                    register.send(id).unwrap();
                    Ok(())
                },
            );
            let (sent, received) = tokio::try_join!(send, receive)?;
            ensure!(registered.await? == sent.correlation(hover)?);
            ensure!(sent.correlation(hover)? == received.correlation(hover)?);
            ensure!(received.correlation(changed).is_err());
            ensure!(sent.file_id(hover, &a.certificate, true).is_err());
            ensure!(sent.file_id(hover, &b.certificate, false).is_err());
            ensure!(sent.file_id(hover, &b.certificate, true).is_ok() == (format == Format::File));
        }
        let hover = Hover {
            format: Format::File,
            drag_generation: 1,
            layout_generation: 2,
        };
        for case in ["cancel", "source", "target", "format", "reconnect", "gui"] {
            let (x, y) = pair(&src, &dst).await?;
            let send = async {
                let pending = announce(x, &input, &b.certificate, hover).await?;
                if case == "cancel" {
                    drop(pending);
                    return Ok(None);
                }
                let mut local = hover;
                if case == "source" {
                    local.drag_generation += 1;
                }
                pending.release(local).await.map(Some)
            };
            let mut target = hover;
            if case == "format" {
                target.format = Format::Png;
            }
            let current = if case == "reconnect" { &stale } else { &peer };
            let receive = await_registered_drop(
                y,
                current,
                &a.certificate,
                target,
                || (case != "target").then_some(target),
                |_| async {
                    ensure!(case != "gui");
                    Ok(())
                },
            );
            let (sent, received) = tokio::join!(send, receive);
            ensure!(received.is_err() && !matches!(sent, Ok(Some(_))));
        }
        Ok(())
    }
}
