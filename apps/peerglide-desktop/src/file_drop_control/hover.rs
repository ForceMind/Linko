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
        let port = if sending { 0 } else { PORT };
        let bind = if peer.is_ipv4() {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))
        } else {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, port))
        };
        let endpoint = layout_reservation::endpoint(bind, config.identity, config.pin)?;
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
                    tx.send(Event::armed(session, request, PORT)).await?;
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
