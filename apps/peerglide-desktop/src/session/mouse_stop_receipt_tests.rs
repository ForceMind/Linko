//! Authenticated loopback workers for the pointer-only stop receipt.
use super::{recovery::Recovery, send, transport, MotionOutbox};
use anyhow::{ensure, Context, Result};
use peerglide_protocol::{
    decode, encode, Edge, Input, InputCapabilities, Message, Motion, MAX_FRAME, VERSION,
};
use serde_json::{json, Value};
use std::time::Duration;

const LEASE: u64 = 7;
const GENERATION: u64 = 3;
const NOW: u64 = 1;
const REQUEST: u64 = 11;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
struct StopId {
    session: [u8; 16],
    lease: u64,
    generation: u64,
    request: u64,
}

impl StopId {
    fn current(session: [u8; 16]) -> Self {
        Self {
            session,
            lease: LEASE,
            generation: GENERATION,
            request: REQUEST,
        }
    }

    fn frame(self, kind: &str) -> Value {
        json!({
            "probe": kind,
            "session": self.session,
            "lease": self.lease,
            "generation": self.generation,
            "request": self.request,
        })
    }
}

struct Worker {
    connection: quinn::Connection,
    _endpoint: quinn::Endpoint,
    tx: quinn::SendStream,
    rx: quinn::RecvStream,
}

impl Worker {
    fn stop_id(&self) -> Result<StopId> {
        let mut binding = [0; 16];
        self.connection
            .export_keying_material(&mut binding, b"linko pointer stop fixture", b"v1")
            .map_err(|_| anyhow::anyhow!("missing stop receipt session binding"))?;
        Ok(StopId::current(binding))
    }

    async fn hello(&mut self, offer: bool, dialer: bool) -> Result<bool> {
        let mut hello = serde_json::to_value(Message::Hello {
            version: VERSION,
            capabilities: InputCapabilities::default(),
        })?;
        if offer {
            hello["Hello"]["pointer_stop_fixture"] = json!(1);
        }
        if dialer {
            self.send_control(&hello).await?;
        }
        let mut buffer = [0; MAX_FRAME];
        let peer = transport::receive_frame(&mut self.rx, &mut buffer).await?;
        ensure!(matches!(
            transport::decode_message(peer)?,
            Message::Hello {
                version: VERSION,
                ..
            }
        ));
        let peer: Value = serde_json::from_slice(peer)?;
        if !dialer {
            self.send_control(&hello).await?;
        }
        Ok(offer && peer["Hello"]["pointer_stop_fixture"].as_u64() == Some(1))
    }

    async fn send_control(&mut self, frame: &Value) -> Result<()> {
        transport::send_frame(&mut self.tx, &serde_json::to_vec(frame)?).await
    }

    async fn receive_control(&mut self) -> Result<Value> {
        let mut buffer = [0; MAX_FRAME];
        let frame = transport::receive_frame(&mut self.rx, &mut buffer).await?;
        Ok(serde_json::from_slice(frame)?)
    }

    fn send_motion(&self, motion: Motion) -> Result<()> {
        self.connection.send_datagram(encode(&motion)?.into())?;
        Ok(())
    }

    async fn receive_motion(&self) -> Result<Motion> {
        decode(&self.connection.read_datagram().await?).map_err(anyhow::Error::msg)
    }
}

async fn workers(source_offer: bool, target_offer: bool) -> Result<(Worker, Worker, bool)> {
    let a = transport::Identity::generate()?;
    let b = transport::Identity::generate()?;
    let bind = "127.0.0.1:0".parse()?;
    let source = transport::endpoint(bind, &a, &b.certificate)?;
    let target = transport::endpoint(bind, &b, &a.certificate)?;
    let address = target.local_addr()?;
    let dialer = async {
        let connection = source.connect(address, "peerglide.local")?.await?;
        transport::verify_peer(&connection, &b.certificate)?;
        let (tx, rx) = connection.open_bi().await?;
        let mut worker = Worker {
            connection,
            _endpoint: source.clone(),
            tx,
            rx,
        };
        let mutual = worker.hello(source_offer, true).await?;
        Ok::<_, anyhow::Error>((worker, mutual))
    };
    let listener = async {
        let connection = target.accept().await.context("no fixture peer")?.await?;
        transport::verify_peer(&connection, &a.certificate)?;
        let (tx, rx) = connection.accept_bi().await?;
        let mut worker = Worker {
            connection,
            _endpoint: target.clone(),
            tx,
            rx,
        };
        let mutual = worker.hello(target_offer, false).await?;
        Ok::<_, anyhow::Error>((worker, mutual))
    };
    let ((source_worker, source_mutual), (target_worker, target_mutual)) =
        tokio::time::timeout(TIMEOUT, async { tokio::try_join!(dialer, listener) }).await??;
    assert_eq!(source_mutual, target_mutual);
    Ok((source_worker, target_worker, source_mutual))
}

async fn exchange_pointer(from: &mut Worker, to: &mut Worker, message: Message) -> Result<Message> {
    send(&mut from.tx, &message).await?;
    tokio::time::timeout(TIMEOUT, transport::receive(&mut to.rx)).await?
}

#[tokio::test]
async fn negotiated_handoff_round_trip_on_both_authenticated_roles() -> Result<()> {
    use super::handoff::Handoff;
    use peerglide_protocol::input_hello::Offers;
    for reverse in [false, true] {
        let (mut a, mut b, _) = workers(false, false).await?;
        let (source, target) = if reverse {
            (&mut b, &mut a)
        } else {
            (&mut a, &mut b)
        };
        let offer = Offers {
            pointer_stop: true,
            ..Offers::default()
        };
        let hello = async |worker: &mut Worker| {
            super::super::exchange_hello_features(
                &mut worker.tx,
                &mut worker.rx,
                InputCapabilities::default(),
                offer,
            )
            .await
        };
        let (left, right) = tokio::try_join!(hello(source), hello(target))?;
        assert_eq!(left.1, offer);
        assert_eq!(right.1, offer);
        let mut owner = Handoff::default();
        let mut receiver = Handoff::default();
        owner.begin(LEASE, 10);
        receiver.begin(LEASE, 10);
        assert!(receiver.candidate(509, false).is_none());
        assert!(receiver.candidate(510, true).is_none());
        receiver.moved(511);
        assert!(receiver.candidate(1010, false).is_none());
        let candidate = receiver.candidate(1011, false).unwrap();
        let Message::PointerStop { lease, request } =
            exchange_pointer(target, source, candidate).await?
        else {
            anyhow::bail!("expected pointer request");
        };
        assert_eq!(lease, LEASE);
        let busy = owner.stop(request, 1012, 1011, false).unwrap();
        let Message::PointerStopped { accepted, .. } =
            exchange_pointer(source, target, busy).await?
        else {
            anyhow::bail!("expected refusal");
        };
        assert!(!accepted);
        assert!(!receiver.receipt(request, accepted, 1013));
        let candidate = receiver.candidate(1511, false).unwrap();
        let Message::PointerStop { request, .. } =
            exchange_pointer(target, source, candidate).await?
        else {
            anyhow::bail!("missing idle request");
        };
        let reply = owner.stop(request, 1512, 1011, false).unwrap();
        assert!(owner.sealed());
        let Message::PointerStopped { accepted, .. } =
            exchange_pointer(source, target, reply).await?
        else {
            anyhow::bail!("missing receipt");
        };
        assert!(!receiver.receipt(request - 1, true, 1513));
        assert!(receiver.receipt(request, accepted, 1513));
        assert!(receiver.sealed());
        assert!(receiver.local(request, 1514));
        let local = Message::PointerLocal { lease, request };
        let Message::PointerLocal { request, .. } = exchange_pointer(target, source, local).await?
        else {
            anyhow::bail!("missing local confirmation");
        };
        assert!(owner.local(request, 1515));
        assert!(owner.ask_return(2.0, 1.0, 2014).is_none());
        let returning = owner.ask_return(2.0, 1.0, 2015).unwrap();
        let Message::PointerReturn { attempt, .. } =
            exchange_pointer(source, target, returning).await?
        else {
            anyhow::bail!("missing return request");
        };
        let ready = receiver
            .respond(request, attempt, 2016, 1514, || Ok(Some([0.3, 0.2])))?
            .unwrap();
        let Message::PointerReady { position, .. } =
            exchange_pointer(target, source, ready).await?
        else {
            anyhow::bail!("missing return anchor");
        };
        assert_eq!(
            owner.ready(request, attempt, position, 2017)?,
            Some((2.0, 1.0))
        );
        let resume = Message::PointerResume {
            request,
            attempt,
            cursor: motion(99, 0.4),
        };
        let Message::PointerResume { cursor, .. } =
            exchange_pointer(source, target, resume).await?
        else {
            anyhow::bail!("missing first motion");
        };
        assert!(receiver.resume(request, attempt, cursor, 2018));
        assert!(!receiver.resume(request, attempt, cursor, 2019));
        let mut ledger = peerglide_core::Receiver::default();
        assert!(ledger.acquire(lease, 2017, true));
        assert!(ledger.motion(cursor, 2018));
        assert!(!ledger.motion(motion(98, 0.1), 2019));
        assert!(receiver.candidate(2518, false).is_some());
        assert!(receiver.expired(3268));
        assert!(!receiver.receipt(request + 1, true, 3268));
        receiver.begin(lease + 1, 4000);
        assert!(!receiver.resume(request, attempt, cursor, 4001));
    }
    Ok(())
}

struct SourcePointer {
    outbox: MotionOutbox,
    stopped: bool,
}

impl SourcePointer {
    fn new() -> Self {
        Self {
            outbox: MotionOutbox::new(tokio::time::Instant::now()),
            stopped: false,
        }
    }

    fn queue(&mut self, motion: Motion) -> bool {
        if self.stopped {
            return false;
        }
        self.outbox.latest = Some(motion);
        true
    }

    fn stop(&mut self, current: StopId, request: &Value) -> bool {
        if self.stopped || *request != current.frame("stop") {
            return false;
        }
        self.stopped = true;
        self.outbox.latest = None;
        true
    }
}

// One pending native pointer operation is enough to exercise the fence.
// This sink records submissions and balanced releases without touching the OS.
struct TargetInput {
    recovery: Recovery,
    scope: StopId,
    waiting: bool,
    peer_stopped: bool,
    pending_move: Option<Motion>,
    pointer: Option<(f64, f64)>,
    pointer_submissions: usize,
    remote_keys: Vec<Input>,
    local_keys: Vec<Input>,
    held_buttons: u8,
}

impl TargetInput {
    fn new(scope: StopId) -> Self {
        Self {
            recovery: Recovery {
                receiver: Default::default(),
                native: false,
                pending_releases: Default::default(),
                driver: None,
                receive_epoch: None,
            },
            scope,
            waiting: false,
            peer_stopped: false,
            pending_move: None,
            pointer: None,
            pointer_submissions: 0,
            remote_keys: Vec::new(),
            local_keys: Vec::new(),
            held_buttons: 0,
        }
    }

    fn accept_motion(&mut self, motion: Motion) -> bool {
        if self.waiting || !self.recovery.receiver.motion(motion, NOW) {
            return false;
        }
        self.pending_move = Some(motion);
        self.pointer_submissions += 1;
        true
    }

    fn request_stop(&mut self) -> Option<Value> {
        if self.waiting
            || self.held_buttons != 0
            || !self.recovery.receiver.accepts(self.scope.lease, NOW)
        {
            return None;
        }
        self.waiting = true;
        Some(self.scope.frame("stop"))
    }

    fn accept_receipt(&mut self, receipt: &Value) -> bool {
        if !self.waiting
            || self.peer_stopped
            || !self.recovery.receiver.accepts(self.scope.lease, NOW)
            || *receipt != self.scope.frame("stopped")
        {
            return false;
        }
        self.peer_stopped = true;
        true
    }

    fn drained(&mut self) {
        if let Some(old) = self.pending_move.take() {
            self.pointer = Some((old.x, old.y));
        }
    }

    fn ready(&self) -> bool {
        self.peer_stopped
            && self.pending_move.is_none()
            && self.recovery.receiver.accepts(self.scope.lease, NOW)
    }

    fn remote_input(&mut self, message: Message) -> Result<bool> {
        let Message::Input {
            lease,
            event,
            cursor,
        } = message
        else {
            anyhow::bail!("expected reliable input");
        };
        if self.waiting {
            // Validate the existing envelope, then route only the key. No
            // anchor or later cursor replay survives the stop fence.
            if cursor.lease != lease || !cursor.valid() || !matches!(event, Input::Key { .. }) {
                return Ok(false);
            }
            return self.recovery.receiver.input_with(lease, event, NOW, |key| {
                self.remote_keys.push(key);
                Ok(())
            });
        }
        let accepted = self.recovery.input_with(
            lease,
            event,
            cursor,
            NOW,
            |point| {
                self.pointer = Some((point.x, point.y));
                self.pointer_submissions += 1;
                Ok(())
            },
            |key| {
                if let Input::Button { button, down } = key {
                    let mask = 1 << button;
                    if down {
                        self.held_buttons |= mask;
                    } else {
                        self.held_buttons &= !mask;
                    }
                } else {
                    self.remote_keys.push(key);
                }
                Ok(())
            },
        )?;
        Ok(accepted)
    }

    fn local_key(&mut self, key: Input) -> bool {
        if !self.recovery.receiver.accepts(self.scope.lease, NOW) || !key.valid() {
            return false;
        }
        self.local_keys.push(key);
        true
    }

    fn recover(&mut self) -> Result<()> {
        self.pending_move = None;
        self.peer_stopped = false;
        self.recovery.release_with(|key| {
            self.remote_keys.push(key);
            Ok(())
        })
    }
}

fn motion(sequence: u64, x: f64) -> Motion {
    Motion {
        lease: LEASE,
        sequence,
        x,
        y: 0.5,
    }
}

fn key(usage: u16, down: bool) -> Input {
    Input::Key { usage, down }
}

fn input(event: Input, old_position: Motion) -> Message {
    Message::Input {
        lease: LEASE,
        event,
        cursor: old_position,
    }
}

async fn grant(source: &mut Worker, target: &mut Worker, input: &mut TargetInput) -> Result<()> {
    send(
        &mut source.tx,
        &Message::Acquire {
            lease: LEASE,
            edge: Edge::Right,
            along: 0.5,
        },
    )
    .await?;
    ensure!(matches!(
        transport::receive(&mut target.rx).await?,
        Message::Acquire { lease: LEASE, .. }
    ));
    assert!(input.recovery.receiver.acquire(LEASE, NOW, true));
    send(&mut target.tx, &Message::Granted { lease: LEASE }).await?;
    ensure!(matches!(
        transport::receive(&mut source.rx).await?,
        Message::Granted { lease: LEASE }
    ));
    Ok(())
}

#[tokio::test]
async fn authenticated_stop_drains_old_motion_without_moving_the_keyboard_target() -> Result<()> {
    tokio::time::timeout(TIMEOUT, async {
        let (mut source, mut target, mutual) = workers(true, true).await?;
        assert!(mutual);
        let id = target.stop_id()?;
        let mut receiving = TargetInput::new(id);
        grant(&mut source, &mut target, &mut receiving).await?;
        let source_task = async {
            let id = source.stop_id()?;
            let mut pointer = SourcePointer::new();
            source.send_motion(motion(1, 0.25))?;
            assert!(pointer.queue(motion(2, 0.9)));
            assert!(pointer.stop(id, &source.receive_control().await?));
            assert!(pointer
                .outbox
                .take_due(tokio::time::Instant::now())
                .is_none());
            assert!(!pointer.queue(motion(3, 0.95)));
            let stale = StopId {
                generation: id.generation - 1,
                ..id
            };
            source.send_control(&stale.frame("stopped")).await?;
            source.send_control(&id.frame("stopped")).await?;
            // A previously accepted packet can arrive after a control receipt.
            source.send_motion(motion(2, 0.9))?;
            send(&mut source.tx, &input(key(4, true), motion(3, 0.95))).await?;
            send(&mut source.tx, &input(key(4, false), motion(4, 0.95))).await?;
            ensure!(matches!(
                transport::receive(&mut source.rx).await?,
                Message::Release {
                    lease: LEASE,
                    cursor: None
                }
            ));
            Ok::<_, anyhow::Error>(())
        };
        let target_task = async {
            assert!(receiving.accept_motion(target.receive_motion().await?));
            target
                .send_control(&receiving.request_stop().unwrap())
                .await?;
            assert!(!receiving.accept_receipt(&target.receive_control().await?));
            assert!(receiving.accept_receipt(&target.receive_control().await?));
            assert!(
                !receiving.ready(),
                "old native pointer operation still pending"
            );
            receiving.drained();
            assert!(receiving.ready());
            assert!(!receiving.accept_receipt(&id.frame("stopped")));

            assert!(!receiving.accept_motion(target.receive_motion().await?));
            assert!(receiving.remote_input(transport::receive(&mut target.rx).await?)?);
            assert!(receiving.local_key(key(5, true)));
            assert!(receiving.local_key(key(5, false)));
            assert!(receiving.remote_input(transport::receive(&mut target.rx).await?)?);
            assert!(receiving.ready());
            assert_eq!(receiving.pointer_submissions, 1);
            assert_eq!(receiving.pointer, Some((0.25, 0.5)));
            assert!(receiving.remote_keys == [key(4, true), key(4, false)]);
            assert!(receiving.local_keys == [key(5, true), key(5, false)]);
            receiving.recover()?;
            assert!(!receiving.ready());
            send(
                &mut target.tx,
                &Message::Release {
                    lease: LEASE,
                    cursor: None,
                },
            )
            .await
        };
        tokio::try_join!(source_task, target_task)?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn missing_stop_receipt_keeps_the_fence_closed_and_recovers_owned_keys() -> Result<()> {
    tokio::time::timeout(TIMEOUT, async {
        for disconnect in [false, true] {
            let (mut source, mut target, mutual) = workers(true, true).await?;
            assert!(mutual);
            let id = target.stop_id()?;
            let mut receiving = TargetInput::new(id);
            grant(&mut source, &mut target, &mut receiving).await?;
            send(&mut source.tx, &input(key(4, true), motion(1, 0.25))).await?;
            assert!(receiving.remote_input(transport::receive(&mut target.rx).await?)?);
            target
                .send_control(&receiving.request_stop().unwrap())
                .await?;
            let mut pointer = SourcePointer::new();
            assert!(pointer.stop(source.stop_id()?, &source.receive_control().await?));
            if disconnect {
                source
                    .connection
                    .close(0u8.into(), b"fixture peer disconnected");
            }
            if disconnect {
                assert!(target.receive_control().await.is_err());
            } else {
                assert!(
                    tokio::time::timeout(Duration::from_millis(150), target.receive_control())
                        .await
                        .is_err()
                );
            }
            assert!(!receiving.ready());
            receiving.recover()?;
            assert!(receiving.remote_keys == [key(4, true), key(4, false)]);
            assert!(!receiving.accept_receipt(&id.frame("stopped")));
            assert!(!receiving.accept_motion(motion(2, 0.95)));
            assert!(!receiving.local_key(key(5, true)));
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn stop_probe_is_mutual_and_dragging_delays_the_request() -> Result<()> {
    tokio::time::timeout(TIMEOUT, async {
        let (mut source, mut target, mutual) = workers(true, false).await?;
        assert!(!mutual);
        send(&mut source.tx, &Message::Ping { lease: 0 }).await?;
        assert!(matches!(
            transport::receive(&mut target.rx).await?,
            Message::Ping { lease: 0 }
        ));
        let (mut source, mut target, mutual) = workers(true, true).await?;
        assert!(mutual);
        let id = target.stop_id()?;
        let mut receiving = TargetInput::new(id);
        grant(&mut source, &mut target, &mut receiving).await?;
        assert!(receiving.remote_input(input(
            Input::Button {
                button: 1,
                down: true
            },
            motion(1, 0.25)
        ))?);
        assert!(receiving.request_stop().is_none());
        assert!(receiving.remote_input(input(
            Input::Button {
                button: 1,
                down: false
            },
            motion(2, 0.25)
        ))?);
        assert!(receiving.request_stop().is_some());
        let (other, _, _) = workers(true, true).await?;
        assert!(!receiving.accept_receipt(&other.stop_id()?.frame("stopped")));
        receiving.recover()?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}
