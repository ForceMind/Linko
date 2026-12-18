//! The managed input worker owns the v5 binding. Only the ordinary file
//! correlation can leave it, after a real primary release and an OS copy drop.
use super::*;
use peerglide_platform::CaptureRoute;
use peerglide_transport::drag_intent::{self, Format, Hover};
use tokio::sync::{mpsc, oneshot};

const PORT: u16 = 24881;

pub(crate) struct Task {
    pub request: u32,
    pub delivered: bool,
    events: mpsc::Receiver<Event>,
    worker: JoinHandle<()>,
}

impl Drop for Task {
    fn drop(&mut self) {
        if !self.delivered {
            self.worker.abort();
        }
    }
}

impl Task {
    pub(super) fn start(
        session: u32,
        arm: &Arc<Arm>,
        sending: bool,
        config: Config<'_>,
        input: &Connection,
        gate: Option<&CaptureGate>,
    ) -> Result<Self> {
        let gate = gate.context("capture unavailable")?.clone();
        let route = gate.route().context("capture stopped")?;
        ensure!(matches!(route, CaptureRoute::Local(_)));
        let hold = if sending {
            Some(gate.held_primary().context("no local drag")?)
        } else {
            ensure!(gate.idle());
            None
        };
        let mut peer = input.remote_address();
        peer.set_port(PORT);
        let port = if sending || cfg!(test) { 0 } else { PORT };
        let bind = if peer.is_ipv4() {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))
        } else {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, port))
        };
        let endpoint = layout_reservation::endpoint(bind, config.identity, config.pin)?;
        let bound = endpoint.local_addr()?.port();
        let input = input.clone();
        let pin = config.pin.to_vec();
        let arm = arm.clone();
        let request = arm.request;
        let (tx, events) = mpsc::channel(3);
        let worker = tokio::spawn(async move {
            let hover = Hover {
                format: Format::File,
                drag_generation: u64::from(request),
                layout_generation: u64::from(session),
            };
            let current = || gate.is_current(route) && now_ms() < arm.deadline;
            let exchange = async {
                let released = if let Some(hold) = hold {
                    let link = endpoint.connect(peer, "peerglide.local")?.await?;
                    let pending = drag_intent::announce(link, &input, &pin, hover).await?;
                    let (signal, dropped) = oneshot::channel();
                    *arm.release.lock().ok().context("drag cancelled")? = Some(signal);
                    ensure!(current() && gate.held_primary() == Some(hold));
                    tx.send(Event::new(session, request, State::HoverReady, None))
                        .await?;
                    dropped.await?;
                    // An OS drop may beat the end of its native callback.
                    let deadline = now_ms().saturating_add(50);
                    while !gate.released_primary(hold) {
                        ensure!(current() && now_ms() < deadline);
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    let release = pending.release(hover).await?;
                    ensure!(gate.released_primary(hold));
                    release
                } else {
                    tx.send(Event::armed(session, request, bound)).await?;
                    let link = endpoint.accept().await.context("listener ended")?.await?;
                    ensure!(link.remote_address().ip() == peer.ip());
                    let registration = &arm.release;
                    let events = &tx;
                    drag_intent::await_registered_drop(
                        link,
                        &input,
                        &pin,
                        hover,
                        || (current() && gate.idle()).then_some(hover),
                        |id| async move {
                            let (signal, registered) = oneshot::channel();
                            *registration.lock().ok().context("drag cancelled")? = Some(signal);
                            let mut event = Event::new(session, request, State::CopyPending, None);
                            event.copy_id = Some(id);
                            events.send(event).await?;
                            registered.await?;
                            Ok(())
                        },
                    )
                    .await?
                };
                ensure!(current());
                let mut event = Event::new(session, request, State::CopyReleased, None);
                event.copy_id = Some(released.correlation(hover)?);
                tx.send(event).await?;
                // Do not close QUIC before its confirmation reaches the peer.
                tokio::time::sleep(Duration::from_secs(1)).await;
                drop(released);
                Ok::<_, anyhow::Error>(())
            };
            let limit = Duration::from_millis(arm.deadline.saturating_sub(now_ms()));
            let success = tokio::select! {
                biased;
                _ = input.closed() => false,
                result = tokio::time::timeout(limit, exchange) => matches!(result, Ok(Ok(()))),
            };
            if !success {
                let _ = tx
                    .send(Event::new(session, request, State::Rejected, None))
                    .await;
            }
        });
        Ok(Self {
            request,
            delivered: false,
            events,
            worker,
        })
    }

    pub fn poll(&mut self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::IntoFuture;

    #[tokio::test]
    async fn real_input_binding_waits_for_the_receiving_gui_before_file_offer() -> Result<()> {
        let a = Identity::generate()?;
        let b = Identity::generate()?;
        let bind = "127.0.0.1:0".parse()?;
        let client = peerglide_transport::endpoint(bind, &a, &b.certificate)?;
        let server = peerglide_transport::endpoint(bind, &b, &a.certificate)?;
        let connect = client.connect(server.local_addr()?, "peerglide.local")?;
        let accept = server.accept().await.context("missing input")?;
        let (input, remote) = tokio::try_join!(connect, accept.into_future())?;
        let controller = Controller::default();
        let (scope, mut mailbox) = controller.open()?;
        let session = scope.session;
        controller.submit(Command::Hover {
            session,
            request: 1,
            sending: false,
        });
        let config = Config {
            controller: &controller,
            identity: &b,
            pin: &a.certificate,
        };
        let gate = CaptureGate::default();
        let (route, _) = Route::update(&scope, &mut mailbox, config, &remote, Some(&gate), true);
        let Some(Route::Hover(mut task)) = route else {
            anyhow::bail!("receiver did not arm");
        };
        let ready = task.events.recv().await.context("no ready event")?;
        let mut target = server.local_addr()?;
        target.set_port(ready.port.context("no listener")?);
        let sidecar = layout_reservation::endpoint(bind, &a, &b.certificate)?;
        let link = sidecar.connect(target, "peerglide.local")?.await?;
        let hover = Hover {
            format: Format::File,
            drag_generation: 1,
            layout_generation: 1,
        };
        let pending = drag_intent::announce(link, &input, &b.certificate, hover).await?;
        let release = pending.release(hover);
        tokio::pin!(release);
        let event = tokio::select! {
            _ = &mut release => anyhow::bail!("release before registration"),
            result = task.events.recv() => result.context("missing registration")?,
        };
        assert_eq!(event.state, State::CopyPending);
        controller.submit(Command::ExpectCopy {
            session,
            request: 2,
        });
        let early = tokio::time::timeout(Duration::from_millis(20), &mut release).await;
        assert!(early.is_err());
        controller.submit(Command::ExpectCopy {
            session,
            request: 1,
        });
        let received = release.await?;
        assert_eq!(Some(received.correlation(hover)?), event.copy_id);
        let done = task.events.recv().await.context("no final receipt")?;
        assert_eq!(done.state, State::CopyReleased);
        assert_eq!(done.copy_id, event.copy_id);
        Ok(())
    }
}
