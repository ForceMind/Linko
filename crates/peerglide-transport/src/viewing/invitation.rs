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

impl Listener {
    /// The offer contains only the send-only description. No frames before answer.
    pub async fn invite(
        self,
        viewer: SocketAddr,
        window: Window,
        sdp: &[u8],
    ) -> Result<(View, Zeroizing<Vec<u8>>)> {
        ensure!(window.fields().iter().all(|n| *n != 0));
        let connect = async {
            let connection = self.endpoint.connect(viewer, "peerglide.local")?.await?;
            let view = self.authenticate(connection).await?;
            view.monitor();
            let (mut tx, rx) = view.connection.open_bi().await?;
            view.send(&mut tx, window, OFFER, sdp).await?;
            Ok::<_, anyhow::Error>((view, rx))
        };
        let deadline = self.deadline.min(Instant::now() + WAIT);
        let (view, mut rx) = timeout_at(deadline, connect).await??;
        let deadline = self.deadline.min(Instant::now() + DECISION + WAIT);
        let (echo, answer) = timeout_at(deadline, view.receive(&mut rx, ANSWER)).await??;
        ensure!(echo == window, "viewing generation changed");
        Ok((view, answer))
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
    async fn decline_cancel_and_fresh_invitation_do_not_share_authority() -> Result<()> {
        let a = Identity::generate()?;
        let b = Identity::generate()?;
        for mode in 0..3 {
            let addr = "127.0.0.1:0".parse()?;
            let source = Listener::bind(addr, &a, b.certificate.clone().into(), WAIT).await?;
            let viewer = Listener::bind(addr, &b, a.certificate.clone().into(), WAIT).await?;
            let target = viewer.local_addr()?;
            let offer = fixture(OFFER);
            let sender = tokio::spawn(async move {
                source.invite(target, Window::fresh(), &offer).await
            });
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
