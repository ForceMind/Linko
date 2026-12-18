//! One independently consented, receive-only viewer per QUIC connection.
//! Neither endpoint serves input, files or audio. No connection resumption.
use crate::data::{Enrollment, PeerPin};
use crate::{endpoint_alpn, verify_peer, Identity};
use anyhow::{ensure, Context, Result};
use quinn::{crypto::rustls::HandshakeData, Connection, Endpoint, RecvStream, SendStream};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::time::{timeout_at, Instant};
use zeroize::Zeroizing;

mod description;
mod invitation;
pub use invitation::{Invitation, Prepared};

pub(super) const ALPN: &[u8] = b"linko-remote-control/1";
pub(super) const HD_ALPN: &[u8] = b"linko-window-1080p30/1";
const EXPORTER: &[u8] = b"EXPORTER-Linko-Window-View-v1";
const WAIT: Duration = Duration::from_secs(10);
const MAX_DESCRIPTION: usize = 32 * 1024;
const OFFER: u8 = 1;
const ANSWER: u8 = 2;

/// Opaque source identifiers, never a native handle or process ID.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub object: u64,
    pub generation: u64,
    pub view_epoch: u64,
    pub media_generation: u64,
}

impl Window {
    fn fields(self) -> [u64; 4] {
        [
            self.object,
            self.generation,
            self.view_epoch,
            self.media_generation,
        ]
    }
}

/// Construct only for an explicit local viewing decision. Dropping this
/// single-use endpoint while connecting also stops the pending handshake.
pub struct Listener {
    endpoint: Endpoint,
    peer: Vec<u8>,
    enrollment: Enrollment,
    deadline: Instant,
}

/// Keeps only the endpoint driver alive while a private runtime is shutting
/// down. No media session, approval or stream can be acquired from this handle.
pub struct Retirement(Endpoint);

impl Retirement {
    pub async fn finish(self) {
        self.0.close(0u8.into(), b"view ended");
        let _ = tokio::time::timeout(Duration::from_secs(1), self.0.wait_idle()).await;
    }
}

impl Listener {
    pub async fn bind(
        addr: SocketAddr,
        local: &Identity,
        peer: PeerPin,
        consent: Duration,
    ) -> Result<Self> {
        Self::bind_profiles(addr, local, peer, consent, false).await
    }

    pub async fn bind_profiles(
        addr: SocketAddr,
        local: &Identity,
        peer: PeerPin,
        consent: Duration,
        hd: bool,
    ) -> Result<Self> {
        ensure!(!consent.is_zero() && consent <= Duration::from_secs(600));
        let deadline = Instant::now() + consent;
        let (peer, enrollment) = peer.bind(local);
        ensure!(
            peer != local.certificate,
            "viewing requires a distinct peer"
        );
        enrollment.check().await?;
        Ok(Self {
            endpoint: endpoint_alpn(addr, local, &peer, if hd { HD_ALPN } else { ALPN })?,
            peer,
            enrollment,
            deadline,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    pub fn retirement(&self) -> Retirement {
        Retirement(self.endpoint.clone())
    }

    /// Called by the source after the user explicitly selects one window.
    pub async fn offer(self, window: Window, sdp: &[u8]) -> Result<(View, Zeroizing<Vec<u8>>)> {
        ensure!(window.fields().iter().all(|n| *n != 0));
        let deadline = self.deadline.min(Instant::now() + WAIT);
        let exchange = async {
            let incoming = self.endpoint.accept().await.context("listener closed")?;
            let view = self.authenticate(incoming.await?).await?;
            let (mut tx, mut rx) = view.connection.open_bi().await?;
            view.send(&mut tx, window, OFFER, sdp).await?;
            let (echo, answer) = view.receive(&mut rx, ANSWER).await?;
            ensure!(window == echo, "viewing generation changed");
            view.monitor();
            Ok((view, answer))
        };
        tokio::select! {
            biased;
            _ = self.enrollment.invalidated() => anyhow::bail!("viewing revoked"),
            result = timeout_at(deadline, exchange) => result?,
        }
    }

    /// The media adapter validates the offer and creates a receive-only answer.
    pub async fn watch<F, Fut>(
        self,
        source: SocketAddr,
        approved: Window,
        answer: F,
    ) -> Result<(View, Window)>
    where
        F: FnOnce(Zeroizing<Vec<u8>>) -> Fut,
        Fut: std::future::Future<Output = Result<Zeroizing<Vec<u8>>>>,
    {
        let deadline = self.deadline.min(Instant::now() + WAIT);
        let exchange = async {
            let connecting = self.endpoint.connect(source, "peerglide.local")?;
            let view = self.authenticate(connecting.await?).await?;
            let (mut tx, mut rx) = view.connection.accept_bi().await?;
            let (window, offer) = view.receive(&mut rx, OFFER).await?;
            ensure!(window == approved, "window no longer authorized");
            let sdp = tokio::select! {
                biased;
                _ = view.connection.closed() => anyhow::bail!("viewing disconnected"),
                response = answer(offer) => response?,
            };
            view.send(&mut tx, window, ANSWER, &sdp).await?;
            view.monitor();
            Ok((view, window))
        };
        tokio::select! {
            biased;
            _ = self.enrollment.invalidated() => anyhow::bail!("viewing revoked"),
            result = timeout_at(deadline, exchange) => result?,
        }
    }

    async fn authenticate(&self, connection: Connection) -> Result<View> {
        let data = connection
            .handshake_data()
            .context("missing viewing handshake")?
            .downcast::<HandshakeData>()
            .map_err(|_| anyhow::anyhow!("invalid viewing handshake"))?;
        let hd = data.protocol.as_deref() == Some(HD_ALPN);
        ensure!(hd || data.protocol.as_deref() == Some(ALPN));
        verify_peer(&connection, &self.peer)?;
        let view = View {
            hd,
            connection,
            _endpoint: self.endpoint.clone(),
            enrollment: self.enrollment.clone(),
            deadline: self.deadline,
        };
        view.check().await?;
        Ok(view)
    }
}

/// Media lifetime guard. Race the worker against ended() and clear on either exit.
pub struct View {
    hd: bool,
    connection: Connection,
    _endpoint: Endpoint,
    enrollment: Enrollment,
    deadline: Instant,
}

impl Drop for View {
    fn drop(&mut self) {
        self.connection.close(0u8.into(), b"view ended");
    }
}

impl View {
    // A media adapter may be busy starting its decoder. Keep the consent
    // deadline independent of when that adapter first polls ended().
    fn monitor(&self) {
        let enrollment = self.enrollment.clone();
        let connection = self.connection.clone();
        let deadline = self.deadline;
        tokio::spawn(async move {
            tokio::select! {
                _ = connection.closed() => return,
                _ = enrollment.invalidated() => (),
                _ = tokio::time::sleep_until(deadline) => (),
            }
            connection.close(0u8.into(), b"view ended");
        });
    }

    pub async fn ended(&self) {
        self.connection.closed().await;
    }

    async fn check(&self) -> Result<()> {
        self.enrollment.check().await?;
        ensure!(self.connection.close_reason().is_none());
        ensure!(Instant::now() < self.deadline, "viewing expired");
        Ok(())
    }

    fn proof(&self, window: Window, role: u8) -> Result<[u8; 32]> {
        let mut context = [role; 33];
        let (chunks, _) = context[1..].as_chunks_mut::<8>();
        for (chunk, field) in chunks.iter_mut().zip(window.fields()) {
            chunk.copy_from_slice(&field.to_be_bytes());
        }
        let mut proof = [0; 32];
        self.connection
            .export_keying_material(&mut proof, EXPORTER, &context)
            .map_err(|_| anyhow::anyhow!("view binding unavailable"))?;
        Ok(proof)
    }

    async fn send(
        &self,
        stream: &mut SendStream,
        window: Window,
        role: u8,
        sdp: &[u8],
    ) -> Result<()> {
        ensure!((1..=MAX_DESCRIPTION).contains(&sdp.len()));
        description::validate(sdp, role, None)?;
        self.check().await?;
        for field in window.fields() {
            stream.write_all(&field.to_be_bytes()).await?;
        }
        stream.write_all(&self.proof(window, role)?).await?;
        stream.write_all(&(sdp.len() as u32).to_be_bytes()).await?;
        stream.write_all(sdp).await?;
        stream.finish()?;
        self.check().await
    }

    async fn receive(
        &self,
        stream: &mut RecvStream,
        role: u8,
    ) -> Result<(Window, Zeroizing<Vec<u8>>)> {
        use tokio::io::AsyncReadExt;
        let window = Window {
            object: stream.read_u64().await?,
            generation: stream.read_u64().await?,
            view_epoch: stream.read_u64().await?,
            media_generation: stream.read_u64().await?,
        };
        ensure!(window.fields().iter().all(|n| *n != 0));
        let mut proof = [0; 32];
        stream.read_exact(&mut proof).await?;
        ensure!(proof == self.proof(window, role)?, "wrong viewing binding");
        let length = stream.read_u32().await? as usize;
        ensure!((1..=MAX_DESCRIPTION).contains(&length));
        let mut sdp = Zeroizing::new(vec![0; length]);
        stream.read_exact(&mut sdp).await?;
        ensure!(stream.read(&mut [0]).await?.is_none());
        let remote = self.connection.remote_address().ip().to_canonical();
        description::validate(&sdp, role, Some(remote))?;
        self.check().await?;
        Ok((window, sdp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use description::fixture;

    const WINDOW: Window = Window {
        object: 1,
        generation: 2,
        view_epoch: 3,
        media_generation: 4,
    };

    async fn listener(local: &Identity, peer: &Identity) -> Result<Listener> {
        Listener::bind(
            "127.0.0.1:0".parse()?,
            local,
            peer.certificate.clone().into(),
            WAIT,
        )
        .await
    }

    #[tokio::test]
    async fn pinned_exchange_separates_roles_generations_and_reconnects() -> Result<()> {
        let source = Identity::generate()?;
        let viewer = Identity::generate()?;
        let mut previous = None;
        for _ in 0..2 {
            let left = listener(&source, &viewer).await?;
            let right = listener(&viewer, &source).await?;
            let addr = left.local_addr()?;
            let description = fixture(OFFER);
            let ((sender, answer), (receiver, window)) = tokio::try_join!(
                left.offer(WINDOW, &description),
                right.watch(addr, WINDOW, |offer| async move {
                    ensure!(offer.as_slice() == fixture(OFFER));
                    Ok(Zeroizing::new(fixture(ANSWER)))
                })
            )?;
            ensure!(answer.as_slice() == fixture(ANSWER) && window == WINDOW);
            let proof = sender.proof(window, OFFER)?;
            ensure!(proof == receiver.proof(window, OFFER)?);
            ensure!(proof != receiver.proof(window, ANSWER)?);
            let mut old = window;
            old.view_epoch -= 1;
            ensure!(proof != receiver.proof(old, OFFER)?);
            ensure!(previous != Some(proof));
            previous = Some(proof);
            drop(sender);
            tokio::time::timeout(WAIT, receiver.ended()).await?;
            ensure!(receiver.check().await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn v5_input_cannot_negotiate_a_viewing_session() -> Result<()> {
        let source = Identity::generate()?;
        let viewer = Identity::generate()?;
        let left = listener(&source, &viewer).await?;
        let right = crate::endpoint("127.0.0.1:0".parse()?, &viewer, &source.certificate)?;
        let connecting = right.connect(left.local_addr()?, "peerglide.local")?;
        let exchange = async { tokio::join!(left.offer(WINDOW, b"offer"), connecting) };
        let (offer, connection) = tokio::time::timeout(WAIT, exchange).await?;
        ensure!(offer.is_err() && connection.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn changed_window_is_rejected_before_starting_the_decoder() -> Result<()> {
        let source = Identity::generate()?;
        let viewer = Identity::generate()?;
        let left = listener(&source, &viewer).await?;
        let right = listener(&viewer, &source).await?;
        let addr = left.local_addr()?;
        let mut changed = WINDOW;
        changed.generation += 1;
        let offer = fixture(OFFER);
        let watch = right.watch(addr, WINDOW, |_| async { panic!("unapproved decoder") });
        let (sent, received) = tokio::join!(left.offer(changed, &offer), watch);
        ensure!(sent.is_err() && received.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn malformed_record_never_reaches_the_viewer() -> Result<()> {
        let source = Identity::generate()?;
        let viewer = Identity::generate()?;
        for (role, length) in [(ANSWER, 1), (OFFER, 0), (OFFER, 32769), (OFFER, 2)] {
            let left = listener(&source, &viewer).await?;
            let right = listener(&viewer, &source).await?;
            let addr = left.local_addr()?;
            let send = async {
                let incoming = left.endpoint.accept().await.context("missing viewer")?;
                let view = left.authenticate(incoming.await?).await?;
                let (mut tx, _rx) = view.connection.open_bi().await?;
                for field in WINDOW.fields() {
                    tx.write_all(&field.to_be_bytes()).await?;
                }
                tx.write_all(&view.proof(WINDOW, role)?).await?;
                tx.write_all(&u32::to_be_bytes(length)).await?;
                tx.write_all(&[1]).await?;
                tx.finish()?;
                view.connection.closed().await;
                Ok::<_, anyhow::Error>(())
            };
            let watch = right.watch(addr, WINDOW, |_| async {
                panic!("invalid record admitted")
            });
            let exchange = async { tokio::join!(send, watch) };
            let (sent, result) = tokio::time::timeout(WAIT, exchange).await?;
            sent?;
            ensure!(result.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn idle_adapter_cannot_extend_or_resurrect_viewing_consent() -> Result<()> {
        let path = std::env::temp_dir().join(format!("linko-view-{}", rand::random::<u64>()));
        std::fs::create_dir(&path)?;
        let local = path.join("viewer");
        let pin = path.join("peer.der");
        let source = Identity::generate()?;
        let viewer = Identity::create(&local)?;
        for replace in [true, false] {
            std::fs::write(&pin, &source.certificate)?;
            let left = listener(&source, &viewer).await?;
            let right = Listener::bind(
                "127.0.0.1:0".parse()?,
                &viewer,
                PeerPin::enrolled(source.certificate.clone(), local.clone(), pin.clone()),
                if replace {
                    WAIT
                } else {
                    Duration::from_secs(3)
                },
            )
            .await?;
            let addr = left.local_addr()?;
            let offer = fixture(OFFER);
            let ((sender, _), (receiver, _)) = tokio::try_join!(
                left.offer(WINDOW, &offer),
                right.watch(addr, WINDOW, |_| async {
                    Ok(Zeroizing::new(fixture(ANSWER)))
                })
            )?;
            if replace {
                std::fs::write(&pin, Identity::generate()?.certificate)?;
            }
            // Observe the raw transport only. Neither owner polls ended().
            tokio::time::timeout(Duration::from_secs(6), async {
                tokio::join!(sender.connection.closed(), receiver.connection.closed())
            })
            .await?;
            std::fs::write(&pin, &source.certificate)?;
            ensure!(sender.check().await.is_err() && receiver.check().await.is_err());
            ensure!(receiver.enrollment.revoked() == replace);
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    #[tokio::test]
    async fn replacement_pin_cancels_a_pending_viewing_answer() -> Result<()> {
        let path = std::env::temp_dir().join(format!("linko-view-{}", rand::random::<u64>()));
        std::fs::create_dir(&path)?;
        let local = path.join("viewer");
        let pin = path.join("peer.der");
        let source = Identity::generate()?;
        let viewer = Identity::create(&local)?;
        std::fs::write(&pin, &source.certificate)?;
        let left = listener(&source, &viewer).await?;
        let right = Listener::bind(
            "127.0.0.1:0".parse()?,
            &viewer,
            PeerPin::enrolled(source.certificate.clone(), local, pin.clone()),
            WAIT,
        )
        .await?;
        let addr = left.local_addr()?;
        let mut reached = false;
        let watch = right.watch(addr, WINDOW, |_| async {
            std::fs::write(&pin, Identity::generate()?.certificate)?;
            reached = true;
            std::future::pending().await
        });
        let offer = fixture(OFFER);
        let exchange = async { tokio::join!(left.offer(WINDOW, &offer), watch) };
        let result = tokio::time::timeout(Duration::from_secs(5), exchange).await;
        std::fs::remove_dir_all(path)?;
        let (sent, received) = result?;
        ensure!(reached && sent.is_err() && received.is_err());
        Ok(())
    }
}
