//! The managed input worker owns the v5 binding. Only the ordinary file
//! correlation leaves it. A provisional id cannot authorize transfer.
use super::*;
use drag_intent::deferred;
use peerglide_platform::CaptureRoute;
use peerglide_transport::drag_intent::{self, Format, Hover};
use tokio::sync::{mpsc, oneshot};

const PORT: u16 = 24881;

type Reservation = (u64, oneshot::Sender<oneshot::Receiver<()>>);

#[derive(Default)]
pub(super) struct Flight {
    prepare: Mutex<Option<oneshot::Sender<()>>>,
    claim: Mutex<Option<(u64, oneshot::Sender<()>)>>,
    dropped: Mutex<Option<oneshot::Sender<()>>>,
}

impl Flight {
    pub(super) fn prepare(&self) {
        if let Some(tx) = self.prepare.lock().ok().and_then(|mut tx| tx.take()) {
            let _ = tx.send(());
        }
    }

    pub(super) fn take_claim(&self, lease: u64) -> Option<oneshot::Sender<()>> {
        let mut slot = self.claim.lock().ok()?;
        if slot.as_ref()?.0 != lease {
            return None;
        }
        Some(slot.take()?.1)
    }

    pub(super) fn target_end(&self, dropped: bool) {
        if let Some(tx) = self.dropped.lock().ok().and_then(|mut tx| tx.take()) {
            if dropped {
                let _ = tx.send(());
            }
        }
    }
}

pub(crate) struct Task {
    pub request: u32,
    pub delivered: bool,
    pub hold: Option<HeldPrimary>,
    reserve: Option<oneshot::Sender<Reservation>>,
    pub deferred: bool,
    physical_up: Option<oneshot::Sender<()>>,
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
        allow_receive: bool,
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
        let (tx, events) = mpsc::channel(4);
        let (reserve, reservation) = oneshot::channel::<Reservation>();
        let (physical_up, released_primary) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let hover = Hover {
                format: Format::File,
                drag_generation: u64::from(request),
                layout_generation: u64::from(session),
            };
            let gate = &gate;
            let current = || gate.is_current(route) && now_ms() < arm.deadline;
            let exchange = async {
                let mut promised = false;
                let released = if let Some(hold) = hold {
                    let link = endpoint.connect(peer, "peerglide.local")?.await?;
                    let offer = if let Some(name) = &arm.name {
                        deferred::announce(link, &input, &pin, hover, name, || {
                            current() && gate.held_primary() == Some(hold)
                        })
                        .await?
                    } else {
                        deferred::Offer::Ordinary(
                            drag_intent::announce(link, &input, &pin, hover).await?,
                        )
                    };
                    ensure!(current() && gate.held_primary() == Some(hold));
                    match offer {
                        deferred::Offer::Ordinary(pending) => {
                            let (signal, dropped) = oneshot::channel();
                            *arm.release.lock().ok().context("drag cancelled")? = Some(signal);
                            tx.send(Event::new(session, request, State::HoverReady, None))
                                .await?;
                            dropped.await?;
                            let deadline = now_ms().saturating_add(50);
                            while !gate.released_primary(hold) {
                                ensure!(current() && now_ms() < deadline);
                                tokio::time::sleep(Duration::from_millis(1)).await;
                            }
                            let release = pending.release(hover).await?;
                            ensure!(gate.released_primary(hold));
                            release
                        }
                        deferred::Offer::Deferred(proposal) => {
                            promised = true;
                            tx.send(Event::new(session, request, State::DeferredReady, None))
                                .await?;
                            let (lease, result) = reservation.await?;
                            let reserved = proposal.reserve(lease).await?;
                            let (confirm, confirmed) = oneshot::channel();
                            ensure!(result.send(confirmed).is_ok());
                            let claimed = reserved.confirm().await?;
                            let (signal, dropped) = oneshot::channel();
                            *arm.release.lock().ok().context("drag cancelled")? = Some(signal);
                            ensure!(confirm.send(()).is_ok());
                            released_primary.await?;
                            dropped.await?;
                            claimed.release(hover).await?
                        }
                    }
                } else {
                    tx.send(Event::armed(session, request, bound)).await?;
                    let link = endpoint.accept().await.context("listener ended")?.await?;
                    ensure!(link.remote_address().ip() == peer.ip());
                    ensure!(current() && gate.idle());
                    let registration = &arm.release;
                    let events = &tx;
                    let (end, ended) = oneshot::channel();
                    let register = |id| async move {
                        let (signal, registered) = oneshot::channel();
                        *registration.lock().ok().context("drag cancelled")? = Some(signal);
                        let mut event = Event::new(session, request, State::CopyPending, None);
                        event.copy_id = Some(id);
                        events.send(event).await?;
                        registered.await?;
                        Ok::<_, anyhow::Error>(())
                    };
                    if allow_receive {
                        let flight = &arm.flight;
                        let deferred_mode = &mut promised;
                        deferred::receive(
                            link,
                            &input,
                            &pin,
                            hover,
                            |id, name| async move {
                                ensure!(current() && gate.idle());
                                let (signal, prepared) = oneshot::channel();
                                *flight.prepare.lock().ok().context("drag cancelled")? =
                                    Some(signal);
                                let mut event =
                                    Event::new(session, request, State::DeferredPending, None);
                                event.name =
                                    Some(peerglide_protocol::file_drop_ipc::PrivateName(name));
                                event.copy_id = Some(id);
                                events.send(event).await?;
                                prepared.await?;
                                ensure!(current() && gate.idle());
                                Ok(())
                            },
                            |lease| {
                                let (signal, confirmed) = oneshot::channel();
                                *flight.dropped.lock().ok().context("drag cancelled")? = Some(end);
                                *flight.claim.lock().ok().context("drag cancelled")? =
                                    Some((lease, signal));
                                Ok(async move { confirmed.await.context("drag cancelled") })
                            },
                            |id, deferred| async move {
                                *deferred_mode = deferred;
                                if deferred {
                                    ended.await?;
                                } else {
                                    ensure!(current() && gate.idle());
                                }
                                register(id).await?;
                                ensure!(deferred || (current() && gate.idle()));
                                Ok(())
                            },
                        )
                        .await?
                    } else {
                        drag_intent::await_registered_drop(
                            link,
                            &input,
                            &pin,
                            hover,
                            || (current() && gate.idle()).then_some(hover),
                            register,
                        )
                        .await?
                    }
                };
                ensure!(promised || current());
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
            hold,
            reserve: Some(reserve),
            physical_up: Some(physical_up),
            deferred: false,
            delivered: false,
            events,
            worker,
        })
    }

    pub fn poll(&mut self) -> Option<Event> {
        let event = self.events.try_recv().ok()?;
        self.deferred |= matches!(event.state, State::DeferredReady | State::DeferredPending);
        Some(event)
    }

    pub fn released(&mut self) -> bool {
        self.hold = None;
        self.physical_up
            .take()
            .is_some_and(|tx| tx.send(()).is_ok())
    }

    pub async fn reserve(&mut self, lease: u64) -> Result<Option<SourceReservation>> {
        let (tx, rx) = oneshot::channel();
        let reserve = self.reserve.take().context("drag already reserved")?;
        ensure!(self.deferred && reserve.send((lease, tx)).is_ok());
        Ok(Some(SourceReservation::Deferred(rx.await?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::IntoFuture;

    #[tokio::test]
    async fn deferred_copy_needs_granted_lease_then_actual_target_release() -> Result<()> {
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
        let request = 1;
        controller.submit(Command::Hover {
            session,
            request,
            sending: false,
        });
        let config = Config {
            controller: &controller,
            identity: &b,
            pin: &a.certificate,
        };
        let gate = CaptureGate::default();
        let (route, _) = Route::update(&scope, &mut mailbox, config, &remote, Some(&gate), true);
        let mut route = route.context("no listener")?;
        let Route::Hover(task) = &mut route else {
            anyhow::bail!("missing hover")
        };
        let ready = task.events.recv().await.context("no ready")?;
        let mut target = server.local_addr()?;
        target.set_port(ready.port.context("missing port")?);
        let endpoint = layout_reservation::endpoint(bind, &a, &b.certificate)?;
        let link = endpoint.connect(target, "peerglide.local")?.await?;
        let hover = Hover {
            format: Format::File,
            drag_generation: 1,
            layout_generation: 1,
        };
        let sender = deferred::announce(
            link,
            &input,
            &b.certificate,
            hover,
            "报告 😀.tar.gz",
            || true,
        );
        let prepare = async {
            let pending = task.events.recv().await.context("no proposal")?;
            assert_eq!(pending.state, State::DeferredPending);
            assert_eq!(pending.name.unwrap().0, "报告 😀.tar.gz");
            controller.submit(Command::PrepareCopy { session, request });
            pending.copy_id.context("missing id")
        };
        let (offer, id) = tokio::try_join!(sender, prepare)?;
        let deferred::Offer::Deferred(proposal) = offer else {
            anyhow::bail!("unexpected legacy fallback")
        };
        let lease = 9;
        let reserved = proposal.reserve(lease).await?;
        assert!(scope
            .resolve(&route, &remote, &a.certificate, 8, true)
            .is_none());
        let matched = scope
            .resolve(&route, &remote, &a.certificate, lease, true)
            .context("no lease")?;
        assert_eq!(matched.state, State::Matched);
        controller.submit(Command::Ready {
            session,
            request,
            lease,
        });
        assert!(scope.advance_claim(|_| true).is_none());
        controller.submit(Command::PrepareTarget {
            session,
            request,
            lease,
            entry: EntryPoint::new(0.5, 0.5).unwrap(),
        });
        assert_eq!(
            scope.advance_claim(|l| l == lease).unwrap().state,
            State::Claimed
        );
        let claimed = reserved.confirm().await?;
        let mut cursor = Motion {
            lease,
            sequence: 1,
            x: 0.0,
            y: 0.2,
        };
        let button = |down| Input::Button { button: 1, down };
        assert!(matches!(
            scope.target_input(lease, button(true), cursor),
            TargetAction::AtEntry(_)
        ));
        assert_eq!(scope.target_down(lease).unwrap().state, State::TargetDown);
        controller.submit(Command::TargetStarted {
            session,
            request,
            lease,
        });
        cursor.sequence += 1;
        assert!(matches!(
            scope.target_input(lease, button(false), cursor),
            TargetAction::Drop(_)
        ));
        let Route::Hover(task) = &mut route else {
            unreachable!()
        };
        let release = claimed.release(hover);
        tokio::pin!(release);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut release)
                .await
                .is_err()
        );
        assert!(task.poll().is_none());
        controller.submit(Command::TargetDropReady {
            session,
            request,
            lease,
        });
        assert!(scope.confirmed_drop(lease).is_some());
        assert_eq!(
            scope.end_target(lease, true).unwrap().state,
            State::TargetReleased
        );
        let registration = task.events.recv().await.context("missing registration")?;
        assert_eq!(registration.state, State::CopyPending);
        assert_eq!(registration.copy_id, Some(id));
        assert!(scope.confirmed_drop(lease).is_none());
        controller.submit(Command::ExpectCopy { session, request });
        let released = release.await?;
        assert_eq!(released.correlation(hover)?, id);
        Ok(())
    }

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
