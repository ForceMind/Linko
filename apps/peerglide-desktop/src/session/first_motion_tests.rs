use super::{monitor_layout, run_with_diagnostics, send, transport, Policy, SessionControls};
use anyhow::{ensure, Context, Result};
use peerglide_platform::context::{PermissionStatus, SecureInput};
use peerglide_platform::input_diagnostics::{Count, InputDiagnostics, LeaseCount, Phase};
use peerglide_platform::{now_ms, CaptureGate, CaptureRoute, Captured};
use peerglide_protocol::{decode, encode, Edge, Input, InputCapabilities, Message, Motion};
use std::{
    io::Write,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};

mod file_load;

const LETTER_USAGE: u16 = 4;
const F13_USAGE: u16 = 0x68;
const MIDDLE_BUTTON: u8 = 3;

pub(crate) struct SourceCapture {
    pub(super) events: mpsc::Receiver<Captured>,
    pub(super) installed: oneshot::Sender<CaptureGate>,
}

fn hosted_native_ready() -> Result<bool> {
    let hosted = std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
    if !hosted {
        return Ok(false);
    }
    if cfg!(windows) {
        return Ok(true);
    }
    if cfg!(target_os = "macos") {
        let report = peerglide_platform::context::permissions();
        let has_layout = monitor_layout(true).is_some();
        let ready = report.accessibility == PermissionStatus::Granted
            && report.input_monitoring == PermissionStatus::Granted
            && report.secure_input == SecureInput::Inactive
            && has_layout;
        writeln!(
            std::io::stdout().lock(),
            "macos hosted precheck: accessibility={} input_monitoring={} input_desktop={} secure_input={} layout={} native_ready={}",
            report.accessibility.code(),
            report.input_monitoring.code(),
            report.input_desktop.code(),
            report.secure_input.code(),
            has_layout,
            ready
        )?;
        if !ready {
            writeln!(
                std::io::stdout().lock(),
                "macos hosted coverage gap: native event tap and injection skipped because OS permissions or display session are unavailable"
            )?;
        }
        return Ok(ready);
    }
    Ok(false)
}

#[tokio::test]
async fn first_motion_after_grant_in_both_connection_roles() -> Result<()> {
    // The workspace test runs on every platform. Real capture and injection are
    // restricted to GitHub-hosted desktops whose read-only precheck passes.
    let native = hosted_native_ready()?;
    let peers = Peers::new()?;
    let mut dialer_status = crate::InputReporter::new(false);
    let mut listener_status = crate::InputReporter::new(false);
    for end in [End::PeerClose, End::PacketLoss, End::Release] {
        let mut routes = vec![(true, Edge::Right), (false, Edge::Left)];
        if end == End::Release {
            // Also exercise the fresh GUI pair: code display on the left, entrant on the right.
            routes.extend([(false, Edge::Right), (true, Edge::Left)]);
        }
        for (source_dials, edge) in routes {
            let (source, target) = if source_dials {
                (&mut dialer_status, &mut listener_status)
            } else {
                (&mut listener_status, &mut dialer_status)
            };
            // A hosted desktop has one native capture owner. Run the two workers
            // in sequence and relay the source's exact first datagram to the target.
            let packet = if native {
                exercise(&peers, source_dials, edge, native, None, end, source)
                    .await
                    .context("source session")?
            } else {
                encode(&Motion {
                    lease: 1,
                    sequence: 1,
                    x: 0.5,
                    y: 0.75,
                })?
            };
            exercise(
                &peers,
                source_dials,
                edge,
                native,
                Some(packet),
                end,
                target,
            )
            .await
            .context("target session")?;
        }
    }
    file_load::verify(native).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    PeerClose,
    PacketLoss,
    Release,
    ReleaseDuringTransfer,
}

impl End {
    fn releases(self) -> bool {
        matches!(self, Self::Release | Self::ReleaseDuringTransfer)
    }
}

// Keep receiving after the cut so the test models silent loss in both
// directions without closing either endpoint or eliciting an ICMP error.
struct Relay {
    address: SocketAddr,
    blocked: Arc<AtomicBool>,
    _task: super::Abort,
}

impl Relay {
    async fn start(dialer: SocketAddr, listener: SocketAddr) -> Result<Self> {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let address = socket.local_addr()?;
        let blocked = Arc::new(AtomicBool::new(false));
        let cut = Arc::clone(&blocked);
        let task = tokio::spawn(async move {
            let mut buffer = vec![0; 65_536];
            while let Ok((len, from)) = socket.recv_from(&mut buffer).await {
                if cut.load(Ordering::Acquire) {
                    continue;
                }
                let to = if from == dialer {
                    listener
                } else if from == listener {
                    dialer
                } else {
                    continue;
                };
                if socket.send_to(&buffer[..len], to).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            address,
            blocked,
            _task: super::Abort(task),
        })
    }
}

struct Peers {
    listener: quinn::Endpoint,
    dialer: quinn::Endpoint,
    listener_id: transport::Identity,
    dialer_id: transport::Identity,
}

impl Peers {
    fn new() -> Result<Self> {
        Self::with_identities(
            transport::Identity::generate()?,
            transport::Identity::generate()?,
        )
    }

    fn with_identities(
        listener_id: transport::Identity,
        dialer_id: transport::Identity,
    ) -> Result<Self> {
        let bind = "127.0.0.1:0".parse()?;
        let listener = transport::endpoint(bind, &listener_id, &dialer_id.certificate)?;
        let dialer = transport::endpoint(bind, &dialer_id, &listener_id.certificate)?;
        Ok(Self {
            listener,
            dialer,
            listener_id,
            dialer_id,
        })
    }

    async fn connect(&self, address: SocketAddr) -> Result<(quinn::Connection, quinn::Connection)> {
        let dial = self.dialer.connect(address, "peerglide.local")?;
        let incoming = self.listener.accept().await.context("listener closed")?;
        let accept = incoming.accept()?;
        let (connected, accepted) = tokio::try_join!(dial, accept)?;
        transport::verify_peer(&connected, &self.listener_id.certificate)?;
        transport::verify_peer(&accepted, &self.dialer_id.certificate)?;
        Ok((connected, accepted))
    }
}

async fn exercise(
    peers: &Peers,
    source_dials: bool,
    edge: Edge,
    native: bool,
    packet: Option<Vec<u8>>,
    end: End,
    reporter: &mut crate::InputReporter,
) -> Result<Vec<u8>> {
    let outbound = packet.is_none();
    let check_holds = end == End::PacketLoss && native && !outbound;
    let diagnostics = Arc::new(InputDiagnostics::default());
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let (publish, events) = mpsc::channel(1);
    let (installed, gate) = oneshot::channel();
    let source_capture = native.then_some(SourceCapture { events, installed });
    let buttons = 1 << (MIDDLE_BUTTON - 1);
    let capabilities = InputCapabilities::new(
        &[LETTER_USAGE, F13_USAGE],
        true,
        buttons,
        end == End::ReleaseDuringTransfer,
    )
    .map_err(anyhow::Error::msg)?;
    let trial = async {
        let address = peers.listener.local_addr()?;
        let relay = if end == End::PacketLoss {
            Some(Relay::start(peers.dialer.local_addr()?, address).await?)
        } else {
            None
        };
        let address = relay.as_ref().map_or(address, |relay| relay.address);
        let (connected, accepted) = peers.connect(address).await?;
        let worker_dials = source_dials == outbound;
        let (worker, counterpart) = if worker_dials {
            (connected, accepted)
        } else {
            (accepted, connected)
        };
        let scripted_peer = async {
            let result = async {
                let (mut tx, mut rx) = control_stream(&counterpart, !worker_dials).await?;
                crate::exchange_hello(&mut tx, &mut rx, capabilities.clone()).await?;
                let gate = if native {
                    Some(gate.await.context("wait for native capture installation")?)
                } else {
                    None
                };
                let packet = if let Some(packet) = packet {
                    let first = probe(
                        &counterpart,
                        &mut tx,
                        &mut rx,
                        edge,
                        native,
                        &diagnostics,
                        &packet,
                    )
                    .await?;
                    if check_holds {
                        press_inputs_before_cut(&mut tx, first).await?;
                    } else if end.releases() {
                        if end == End::ReleaseDuringTransfer {
                            send(
                                &mut tx,
                                &Message::Input {
                                    lease: first.lease,
                                    event: Input::Scroll { x: 0, y: 120 },
                                    cursor: Motion {
                                        sequence: first.sequence + 1,
                                        ..first
                                    },
                                },
                            )
                            .await?;
                            send(&mut tx, &Message::Ping { lease: first.lease }).await?;
                            ensure!(
                                matches!(transport::receive(&mut rx).await?, Message::Pong { lease } if lease == first.lease),
                                "receiver did not acknowledge the active lease during file transfer"
                            );
                        }
                        release_receive(&mut tx, &mut rx, first.lease).await?;
                    }
                    packet
                } else {
                    probe_source(
                        &counterpart,
                        &mut tx,
                        &mut rx,
                        edge,
                        gate.as_ref().context("missing source capture")?,
                        publish,
                        end,
                    )
                    .await?
                };
                match end {
                    End::PeerClose => {
                        counterpart.close(0u8.into(), b"peer exited with active lease");
                    }
                    End::PacketLoss => {
                        let relay = relay.as_ref().context("missing packet relay")?;
                        if let Some(gate) = &gate {
                            ensure!(
                                matches!(
                                    gate.route(),
                                    Some(CaptureRoute::Remote(_) | CaptureRoute::Receiving(_))
                                ),
                                "expected native control to be active before the cut"
                            );
                        }
                        relay.blocked.store(true, Ordering::Release);
                        if let Some(gate) = &gate {
                            observe_local_while_disconnected(gate, &worker, check_holds).await?;
                            if check_holds {
                                writeln!(
                                    std::io::stdout().lock(),
                                    "native receive recovered after packet loss: source_dials={source_dials} key_released=true button_released=true"
                                )?;
                            }
                        }
                        ensure!(
                            matches!(counterpart.closed().await, quinn::ConnectionError::TimedOut),
                            "scripted peer did not time out after packet loss"
                        );
                    }
                    End::Release | End::ReleaseDuringTransfer => {}
                }
                Ok::<_, anyhow::Error>(packet)
            }
            .await;
            if end.releases() || result.is_err() {
                let _ = stop.send(true);
            }
            result
        };
        let session = async {
            let (mut tx, mut rx) = control_stream(&worker, worker_dials).await?;
            let peer = crate::exchange_hello(&mut tx, &mut rx, capabilities.clone()).await?;
            run_with_diagnostics(
                worker.clone(),
                tx,
                rx,
                Policy {
                    allow: true,
                    native,
                    edge: if outbound { edge } else { edge.opposite() },
                    local: capabilities.clone(),
                    peer,
                },
                stopped,
                reporter,
                SessionControls {
                    diagnostics: Some(&diagnostics),
                    source_capture,
                    ..SessionControls::default()
                },
            )
            .await
        };
        let (session_result, peer_result) = tokio::join!(session, scripted_peer);
        // A failed probe requests a managed stop. Report that error before
        // checking how the session ended, after the worker has cleaned up.
        let packet = peer_result?;
        if end == End::PacketLoss {
            let error = session_result.expect_err("a silent connection loss must report a timeout");
            ensure!(
                matches!(
                    worker.close_reason(),
                    Some(quinn::ConnectionError::TimedOut)
                ) && crate::reconnect::retryable(&error),
                "session did not preserve a retryable timeout: {error:#}"
            );
        } else {
            session_result.context("control session stopped with an error")?;
        }
        if native {
            ensure!(
                reporter.last == Some(crate::WorkerInputState::Local),
                "previous native ownership was not recovered"
            );
        }
        if check_holds {
            let snapshot = diagnostics.snapshot(Phase::End);
            ensure!(
                snapshot.lease().count(LeaseCount::KeyReceived) == 1
                    && snapshot.lease().count(LeaseCount::KeyApplied) == 1,
                "target did not count the key before recovering after packet loss"
            );
        }
        if end == End::ReleaseDuringTransfer {
            let snapshot = diagnostics.snapshot(Phase::End);
            if outbound {
                ensure!(snapshot.count(Count::ScrollSent) == 1);
                ensure!(snapshot.count(Count::EdgeReturn) == 1);
            } else {
                ensure!(snapshot.count(Count::ScrollApplied) == 1);
                ensure!(snapshot.count(Count::ReliableFailed) == 0);
            }
        }
        if native && outbound && end == End::Release {
            let snapshot = diagnostics.snapshot(Phase::End);
            for stage in [
                Count::EdgeHit,
                Count::AcquireSent,
                Count::Granted,
                Count::Committed,
            ] {
                ensure!(
                    snapshot.count(stage) == 2,
                    "missed a source crossing: {stage:?}"
                );
            }
            writeln!(
                std::io::stdout().lock(),
                "source crossings verified: source_dials={source_dials} edge={edge:?} count=2"
            )?;
            ensure!(
                snapshot.count(Count::EdgeReturn) == 1 && snapshot.count(Count::PeerRelease) == 1,
                "edge return and peer release were not counted separately"
            );
            ensure!(
                snapshot.lease().count(LeaseCount::KeySent) == 2,
                "the ordinary key pair was not counted as forwarded"
            );
        }
        if cfg!(target_os = "macos") && native && outbound {
            let snapshot = diagnostics.snapshot(Phase::End);
            let freeze = snapshot.lease();
            ensure!(
                freeze.count(LeaseCount::FreezeAccepted) + freeze.count(LeaseCount::FreezeRejected)
                    > 0,
                "the committed Mac route never requested native cursor freezing"
            );
        }
        Ok(packet)
    };
    let result = tokio::time::timeout(Duration::from_secs(10), trial).await;
    let summary = diagnostics.snapshot(Phase::End);
    writeln!(
        std::io::stdout().lock(),
        "first motion source_dials={source_dials} native={native} outbound={outbound} end={end:?} {summary}"
    )?;
    if cfg!(target_os = "macos") && native && outbound {
        writeln!(
            std::io::stdout().lock(),
            "macOS source freeze result: source_dials={source_dials} end={end:?} {}",
            summary.lease()
        )?;
    }
    result.context("control session deadline")?
}

async fn observe_local_while_disconnected(
    gate: &CaptureGate,
    connection: &quinn::Connection,
    check_holds: bool,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            ensure!(
                connection.close_reason().is_none(),
                "QUIC closed before the native route returned to Local"
            );
            if matches!(gate.route(), Some(CaptureRoute::Local(_)))
                && (!check_holds || injected_holds() == (false, false))
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("native route or held input was not restored after packet loss")?
}

// The OS readback is scoped to these two synthetic inputs on a hosted runner.
// A down-to-up transition is required even if the native driver reports success.
async fn press_inputs_before_cut(tx: &mut quinn::SendStream, mut cursor: Motion) -> Result<()> {
    ensure!(
        injected_holds() == (false, false),
        "test inputs already held before injection"
    );
    let lease = cursor.lease;
    send(tx, &Message::Ping { lease }).await?;
    for event in [
        Input::Key {
            usage: F13_USAGE,
            down: true,
        },
        Input::Button {
            button: MIDDLE_BUTTON,
            down: true,
        },
    ] {
        cursor.sequence += 1;
        send(
            tx,
            &Message::Input {
                lease,
                event,
                cursor,
            },
        )
        .await?;
    }
    tokio::time::timeout(Duration::from_millis(800), async {
        while injected_holds() != (true, true) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .with_context(|| {
        let (key, button) = injected_holds();
        format!("could not observe both presses: key_down={key} button_down={button}")
    })
}

#[cfg(windows)]
fn injected_holds() -> (bool, bool) {
    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    const VK_F13: i32 = 0x7c;
    const VK_MBUTTON: i32 = 0x04;
    // SAFETY: The arguments are supported virtual key codes.
    unsafe {
        (
            GetAsyncKeyState(VK_F13) < 0,
            GetAsyncKeyState(VK_MBUTTON) < 0,
        )
    }
}

#[cfg(target_os = "macos")]
fn injected_holds() -> (bool, bool) {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    }
    const SESSION_STATE: i32 = 0; // Includes synthetic events in the login session.
    const F13: u16 = 105;
    const MIDDLE: u32 = 2;
    // SAFETY: Both functions query documented scalar IDs in the login session.
    unsafe {
        (
            CGEventSourceKeyState(SESSION_STATE, F13),
            CGEventSourceButtonState(SESSION_STATE, MIDDLE),
        )
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn injected_holds() -> (bool, bool) {
    unreachable!("native input readback requires a Windows or macOS hosted desktop");
}

async fn control_stream(
    connection: &quinn::Connection,
    dialed: bool,
) -> Result<(quinn::SendStream, quinn::RecvStream)> {
    if dialed {
        Ok(connection.open_bi().await?)
    } else {
        Ok(connection.accept_bi().await?)
    }
}

async fn probe_source(
    connection: &quinn::Connection,
    tx: &mut quinn::SendStream,
    rx: &mut quinn::RecvStream,
    edge: Edge,
    gate: &CaptureGate,
    events: mpsc::Sender<Captured>,
    end: End,
) -> Result<Vec<u8>> {
    let layout = monitor_layout(true).context("read source display layout")?;
    let bounds = layout
        .displays()
        .iter()
        .find(|display| display.id == layout.primary())
        .context("find source primary display")?
        .bounds;
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    let right = edge == Edge::Right;
    let boundary_x = if right { width - 1.0 } else { 0.0 };
    let overshoot_x = if right { width + 5.0 } else { -5.0 };
    let mut first_packet = None;
    for (round, edge_x) in [boundary_x, overshoot_x].into_iter().enumerate() {
        let local = match gate.route() {
            Some(route @ CaptureRoute::Local(_)) => route,
            _ => anyhow::bail!("source capture did not start Local"),
        };
        if round == 0 {
            // EdgeGate starts with a zero timestamp. Keep the first edge sample
            // out of the initial dwell interval without using up Acquire budget.
            tokio::time::sleep(Duration::from_millis(300u64.saturating_sub(now_ms()))).await;
        } else {
            events
                .send(Captured::Position {
                    x: width * 0.5,
                    y: (height - 1.0) * 0.5,
                    width,
                    height,
                    route: local,
                    primary: None,
                })
                .await
                .context("submit interior position to rearm EdgeGate")?;
            tokio::time::sleep(Duration::from_millis(320)).await;
        }
        events
            .send(Captured::Position {
                x: edge_x,
                y: (height - 1.0) * 0.5,
                width,
                height,
                route: local,
                primary: None,
            })
            .await
            .context("submit source edge position")?;
        let acquire = tokio::time::timeout(Duration::from_secs(2), transport::receive(rx))
            .await
            .context("edge did not produce Acquire")??;
        let Message::Acquire {
            lease,
            edge: requested,
            along,
        } = acquire
        else {
            anyhow::bail!("expected Acquire after the edge position");
        };
        ensure!(
            requested == edge && along == 0.5,
            "unexpected Acquire route"
        );
        ensure!(gate.is_current(local), "source committed before Granted");
        send(tx, &Message::Granted { lease })
            .await
            .context("send Granted to source")?;
        let route = tokio::time::timeout(Duration::from_millis(800), async {
            loop {
                if let Some(route @ CaptureRoute::Remote(_)) = gate.route() {
                    break route;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .context("source capture remained Local after Granted")?;
        if end == End::ReleaseDuringTransfer {
            answer_active_heartbeats(tx, rx, lease).await?;
            ensure!(
                gate.is_current(route),
                "source lost control during file transfer"
            );
        }
        let dx = if right { width * 0.1 } else { -width * 0.1 };
        events
            .send(Captured::Motion { dx, dy: 0.0, route })
            .await
            .context("submit first routed capture motion")?;
        let bytes = tokio::time::timeout(Duration::from_millis(500), connection.read_datagram())
            .await
            .context("committed source did not send its first movement")??;
        let motion: Motion = decode(&bytes).map_err(anyhow::Error::msg)?;
        let expected_x = if right { 0.102 } else { 0.898 };
        ensure!(
            motion.lease == lease
                && motion.sequence == 1
                && (motion.x - expected_x).abs() < 1e-6
                && motion.y == 0.5,
            "first movement did not match the granted route"
        );
        if first_packet.is_none() {
            first_packet = Some(bytes.to_vec());
        }
        if !end.releases() {
            break;
        }
        if end == End::Release && round == 1 {
            verify_ordinary_key_forwarding(tx, rx, &events, route, motion).await?;
        }
        let transfer = end == End::ReleaseDuringTransfer;
        if transfer {
            verify_scroll_forwarding(tx, rx, &events, route, motion).await?;
        }
        if round == 0 {
            let jitter_sequence = if transfer { 3 } else { 2 };
            let back = if right { -1.0 } else { 1.0 };
            events
                .send(Captured::Motion {
                    dx: back * (0.102 * width + 4.0),
                    dy: 0.0,
                    route,
                })
                .await?;
            let packet =
                tokio::time::timeout(Duration::from_millis(500), connection.read_datagram())
                    .await
                    .context("a small return-edge overshoot did not preserve forwarding")??;
            let jitter: Motion = decode(&packet).map_err(anyhow::Error::msg)?;
            ensure!(
                jitter.lease == lease
                    && jitter.sequence == jitter_sequence
                    && gate.is_current(route),
                "a small overshoot returned control before a deliberate push"
            );
            events
                .send(Captured::Motion {
                    dx: 5.0 * back,
                    dy: 0.0,
                    route,
                })
                .await?;
            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    match transport::receive(rx).await? {
                        Message::Ping { lease: active } if active == lease => {
                            send(tx, &Message::Pong { lease }).await?;
                        }
                        Message::Release {
                            lease: active,
                            cursor: Some(cursor),
                        } if active == lease
                            && cursor.lease == lease
                            && (jitter_sequence + 1..=jitter_sequence + 2)
                                .contains(&cursor.sequence) =>
                        {
                            return Ok(());
                        }
                        _ => anyhow::bail!("the return push did not send a terminal Release"),
                    }
                }
            })
            .await
            .context("wait for deliberate edge return")??;
            ensure!(
                connection.close_reason().is_none(),
                "edge return unexpectedly closed the connection"
            );
            writeln!(
                std::io::stdout().lock(),
                "source edge return: edge={edge:?} small_overshoot_forwarded=true terminal_release=true connection_open=true"
            )?;
        } else {
            send(
                tx,
                &Message::Release {
                    lease,
                    cursor: None,
                },
            )
            .await?;
        }
        tokio::time::timeout(Duration::from_millis(800), async {
            loop {
                if matches!(gate.route(), Some(CaptureRoute::Local(_))) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .context("control release did not restore local capture")?;
        // A heartbeat queued before Release can still precede the next
        // Acquire on the reliable stream. Fence the round before rearming.
        send(tx, &Message::Ping { lease: 0 }).await?;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match transport::receive(rx).await? {
                    Message::Pong { lease: 0 } => return Ok(()),
                    Message::Ping { lease: previous } if previous == lease => {}
                    _ => anyhow::bail!("unexpected frame while fencing the released lease"),
                }
            }
        })
        .await
        .context("source did not acknowledge the released round")??;
        if end == End::ReleaseDuringTransfer {
            break;
        }
    }
    first_packet.context("no granted motion packet")
}

async fn verify_scroll_forwarding(
    tx: &mut quinn::SendStream,
    rx: &mut quinn::RecvStream,
    events: &mpsc::Sender<Captured>,
    route: CaptureRoute,
    first: Motion,
) -> Result<()> {
    let event = Input::Scroll { x: 0, y: 120 };
    events.send(Captured::Input { event, route }).await?;
    tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            match transport::receive(rx).await? {
                Message::Ping { lease } if lease == first.lease => {
                    send(tx, &Message::Pong { lease }).await?;
                }
                Message::Input {
                    lease,
                    event: forwarded,
                    cursor,
                } if forwarded == event
                    && lease == first.lease
                    && cursor.lease == lease
                    && cursor.sequence == first.sequence + 1
                    && cursor.x == first.x
                    && cursor.y == first.y =>
                {
                    return Ok(());
                }
                _ => anyhow::bail!("scroll lost its active lease during file transfer"),
            }
        }
    })
    .await
    .context("wait for scroll while the file is transferring")?
}

async fn verify_ordinary_key_forwarding(
    tx: &mut quinn::SendStream,
    rx: &mut quinn::RecvStream,
    events: &mpsc::Sender<Captured>,
    route: CaptureRoute,
    mut motion: Motion,
) -> Result<()> {
    for down in [true, false] {
        let event = Input::Key {
            usage: LETTER_USAGE,
            down,
        };
        motion.sequence += 1;
        events.send(Captured::Input { event, route }).await?;
        tokio::time::timeout(Duration::from_millis(800), async {
            loop {
                match transport::receive(rx).await? {
                    Message::Ping { lease } if lease == motion.lease => {
                        send(tx, &Message::Pong { lease }).await?;
                    }
                    Message::Input {
                        lease,
                        event: forwarded,
                        cursor,
                    } if lease == motion.lease
                        && forwarded == event
                        && cursor.lease == motion.lease
                        && cursor.sequence == motion.sequence
                        && (cursor.x - motion.x).abs() <= f64::EPSILON
                        && (cursor.y - motion.y).abs() <= f64::EPSILON =>
                    {
                        return Ok(());
                    }
                    _ => anyhow::bail!("ordinary key did not follow the active input lease"),
                }
            }
        })
        .await
        .context("wait for the forwarded ordinary key")??;
    }
    writeln!(
        std::io::stdout().lock(),
        "source ordinary key forwarding: down=true up=true lease_active=true"
    )?;
    Ok(())
}

async fn answer_active_heartbeats(
    tx: &mut quinn::SendStream,
    rx: &mut quinn::RecvStream,
    lease: u64,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut deadline = None;
        loop {
            ensure!(
                matches!(transport::receive(rx).await?, Message::Ping { lease: current } if current == lease),
                "source ended the active lease while the file was transferring"
            );
            send(tx, &Message::Pong { lease }).await?;
            let now = tokio::time::Instant::now();
            // Run past the normal one-second source watchdog window.
            if now >= *deadline.get_or_insert(now + Duration::from_millis(1100)) {
                return Ok(());
            }
        }
    })
    .await
    .context("wait for input heartbeats during file transfer")?
}

async fn probe(
    connection: &quinn::Connection,
    tx: &mut quinn::SendStream,
    rx: &mut quinn::RecvStream,
    edge: Edge,
    native: bool,
    diagnostics: &InputDiagnostics,
    packet: &[u8],
) -> Result<Motion> {
    let first: Motion = decode(packet).map_err(anyhow::Error::msg)?;
    let lease = first.lease;
    send(tx, &Message::Ping { lease: 0 })
        .await
        .context("send readiness ping")?;
    ensure!(
        matches!(transport::receive(rx).await?, Message::Pong { lease: 0 }),
        "receiver did not answer readiness ping"
    );
    send(
        tx,
        &Message::Acquire {
            lease,
            edge,
            along: 0.25,
        },
    )
    .await
    .context("send Acquire")?;
    let grant = transport::receive(rx).await.context("wait for Granted")?;
    ensure!(
        matches!(grant, Message::Granted { lease: granted } if granted == lease),
        "receiver did not grant the lease"
    );
    let expected = if native {
        let layout = monitor_layout(native).context("read native display layout")?;
        let bounds = layout
            .displays()
            .iter()
            .find(|display| display.id == layout.primary())
            .context("find primary display for native cursor readback")?
            .bounds;
        Some([
            bounds.left + first.x * (bounds.right - bounds.left),
            bounds.top + first.y * (bounds.bottom - bounds.top),
        ])
    } else {
        None
    };
    connection
        .send_datagram(packet.to_vec().into())
        .context("send first motion")?;
    tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            let snapshot = diagnostics.snapshot(Phase::Sample).to_string();
            if snapshot
                .split_ascii_whitespace()
                .any(|field| field == "apply=1")
            {
                let moved = expected.is_none_or(|point| {
                    peerglide_platform::cursor_position().is_some_and(|current| {
                        (current[0] - point[0]).abs() <= 4.0 && (current[1] - point[1]).abs() <= 4.0
                    })
                });
                if moved {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("first motion did not reach pointer application or native cursor")?;
    Ok(first)
}

async fn release_receive(
    tx: &mut quinn::SendStream,
    rx: &mut quinn::RecvStream,
    lease: u64,
) -> Result<()> {
    send(
        tx,
        &Message::Release {
            lease,
            cursor: None,
        },
    )
    .await?;
    send(tx, &Message::Ping { lease: 0 }).await?;
    ensure!(
        matches!(transport::receive(rx).await?, Message::Pong { lease: 0 }),
        "receiver did not process Release"
    );
    Ok(())
}
