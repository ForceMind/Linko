//! Source-initiated, single-use invitations. No native handles or titles on the wire.
use super::*;

const DECISION: Duration = Duration::from_secs(60);

impl Window {
    pub fn fresh() -> Self {
        let next = || rand::random::<u64>().max(1);
        Self {
            object: next(),
            generation: next(),
            view_epoch: next(),
            media_generation: next(),
        }
    }
}

pub struct Invitation {
    view: View,
    window: Window,
    offer: Zeroizing<Vec<u8>>,
    reply: SendStream,
    expires: Instant,
}

/// A pinned TLS connection with a fixed video profile, not permission to capture.
pub struct Prepared(View);

impl Prepared {
    pub fn hd(&self) -> bool {
        self.0.hd
    }

    pub async fn send(self, window: Window, sdp: &[u8]) -> Result<(View, Zeroizing<Vec<u8>>)> {
        let view = self.0;
        ensure!(window.fields().iter().all(|n| *n != 0));
        let deadline = view.deadline.min(Instant::now() + WAIT);
        let mut rx = timeout_at(deadline, async {
            view.check().await?;
            let (mut tx, rx) = view.connection.open_bi().await?;
            view.send(&mut tx, window, OFFER, sdp).await?;
            Ok::<_, anyhow::Error>(rx)
        })
        .await??;
        let deadline = view.deadline.min(Instant::now() + DECISION + WAIT);
        let (echo, answer) = timeout_at(deadline, view.receive(&mut rx, ANSWER)).await??;
        ensure!(echo == window, "viewing generation changed");
        Ok((view, answer))
    }
}

impl Listener {
    /// The offer contains only the send-only description. No frames before answer.
    pub async fn invite(
        self,
        viewer: SocketAddr,
        window: Window,
        sdp: &[u8],
    ) -> Result<(View, Zeroizing<Vec<u8>>)> {
        self.prepare(viewer).await?.send(window, sdp).await
    }

    pub async fn prepare(self, viewer: SocketAddr) -> Result<Prepared> {
        let connect = async {
            let connection = self.endpoint.connect(viewer, "peerglide.local")?.await?;
            let view = self.authenticate(connection).await?;
            view.monitor();
            Ok(Prepared(view))
        };
        let deadline = self.deadline.min(Instant::now() + WAIT);
        timeout_at(deadline, connect).await?
    }

    /// Only called after an explicit local request to receive one invitation.
    pub async fn incoming(self) -> Result<Invitation> {
        let incoming = tokio::select! {
            biased;
            _ = self.enrollment.invalidated() => anyhow::bail!("viewing revoked"),
            request = timeout_at(self.deadline, self.endpoint.accept()) => {
                request?.context("listener closed")?
            }
        };
        let deadline = self.deadline.min(Instant::now() + WAIT);
        timeout_at(deadline, async {
            let view = self.authenticate(incoming.await?).await?;
            view.monitor();
            let (reply, mut rx) = view.connection.accept_bi().await?;
            let (window, offer) = view.receive(&mut rx, OFFER).await?;
            Ok(Invitation {
                view,
                window,
                offer,
                reply,
                expires: self.deadline.min(Instant::now() + DECISION),
            })
        })
        .await?
    }
}

impl Invitation {
    pub fn hd(&self) -> bool {
        self.view.hd
    }

    pub async fn ended(&self) {
        let _ = timeout_at(self.expires, self.view.ended()).await;
    }

    /// Consumes the exact pending request. Reject by dropping it.
    pub async fn accept<F, Fut>(mut self, answer: F) -> Result<View>
    where
        F: FnOnce(Zeroizing<Vec<u8>>) -> Fut,
        Fut: std::future::Future<Output = Result<Zeroizing<Vec<u8>>>>,
    {
        self.view.check().await?;
        ensure!(Instant::now() < self.expires, "invitation expired");
        let deadline = self.view.deadline.min(Instant::now() + WAIT);
        timeout_at(deadline, async {
            let sdp = tokio::select! {
                biased;
                _ = self.view.ended() => anyhow::bail!("viewing disconnected"),
                result = answer(self.offer) => result?,
            };
            self.view
                .send(&mut self.reply, self.window, ANSWER, &sdp)
                .await?;
            Ok(self.view)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use description::fixture;

    #[tokio::test]
    async fn only_two_hd_peers_select_1080p30() -> Result<()> {
        let a = Identity::generate()?;
        let b = Identity::generate()?;
        for (tx, rx) in [(false, false), (true, false), (false, true), (true, true)] {
            let addr = "127.0.0.1:0".parse()?;
            let source =
                Listener::bind_profiles(addr, &a, b.certificate.clone().into(), WAIT, tx).await?;
            let viewer =
                Listener::bind_profiles(addr, &b, a.certificate.clone().into(), WAIT, rx).await?;
            let target = viewer.local_addr()?;
            let sender = tokio::spawn(async move {
                let prepared = source.prepare(target).await?;
                ensure!(prepared.hd() == (tx && rx));
                prepared.send(Window::fresh(), &fixture(OFFER)).await
            });
            let request = viewer.incoming().await?;
            ensure!(request.hd() == (tx && rx));
            let _receiver = request
                .accept(|_| async { Ok(Zeroizing::new(fixture(ANSWER))) })
                .await?;
            let (_, answer) = sender.await??;
            ensure!(answer.as_slice() == fixture(ANSWER));
        }
        Ok(())
    }

    #[tokio::test]
    async fn decline_cancel_and_fresh_invitation_do_not_share_authority() -> Result<()> {
        let a = Identity::generate()?;
        let b = Identity::generate()?;
        for mode in 0..3 {
            let addr = "127.0.0.1:0".parse()?;
            let source = Listener::bind(addr, &a, b.certificate.clone().into(), WAIT).await?;
            let viewer = Listener::bind(addr, &b, a.certificate.clone().into(), WAIT).await?;
            let target = viewer.local_addr()?;
            let offer = fixture(OFFER);
            let sender =
                tokio::spawn(async move { source.invite(target, Window::fresh(), &offer).await });
            let request = viewer.incoming().await?;
            ensure!(!sender.is_finished());
            match mode {
                0 => {
                    drop(request);
                    ensure!(sender.await?.is_err());
                }
                1 => {
                    sender.abort();
                    request.ended().await;
                    let result = request.accept(|_| async { panic!("stale decoder") }).await;
                    ensure!(result.is_err());
                }
                _ => {
                    let receiver = request
                        .accept(|offer| async move {
                            ensure!(offer.as_slice() == fixture(OFFER));
                            Ok(Zeroizing::new(fixture(ANSWER)))
                        })
                        .await?;
                    let (source, answer) = sender.await??;
                    ensure!(answer.as_slice() == fixture(ANSWER));
                    drop(receiver);
                    tokio::time::timeout(WAIT, source.ended()).await?;
                }
            }
        }
        Ok(())
    }
}
