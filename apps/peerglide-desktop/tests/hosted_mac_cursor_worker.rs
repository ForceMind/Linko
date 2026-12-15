#![cfg(target_os = "macos")]

use anyhow::{bail, ensure, Context, Result};
use peerglide_protocol::{
    decode, input_hello, Edge, Input, InputCapabilities, Message, Motion, VERSION,
};
use peerglide_transport as transport;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGCursorIsVisible() -> u32;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGEventCreateKeyboardEvent(
        source: *const std::ffi::c_void,
        key: u16,
        down: bool,
    ) -> *mut std::ffi::c_void;
    fn CGEventCreateMouseEvent(
        source: *const std::ffi::c_void,
        kind: u32,
        location: Point,
        button: u32,
    ) -> *mut std::ffi::c_void;
    fn CGEventSetDoubleValueField(event: *mut std::ffi::c_void, field: u32, value: f64);
    fn CGEventPost(tap: u32, event: *mut std::ffi::c_void);
    fn CFRelease(object: *mut std::ffi::c_void);
}

fn visible() -> bool {
    // SAFETY: read-only WindowServer query.
    (unsafe { CGCursorIsVisible() }) != 0
}

fn move_cursor(point: Point, dx: f64) -> Result<()> {
    // SAFETY: create/release one owned synthetic event, only on a disposable CI desktop.
    unsafe {
        let event = CGEventCreateMouseEvent(std::ptr::null(), 5, point, 0);
        ensure!(!event.is_null(), "cannot create hosted mouse motion");
        CGEventSetDoubleValueField(event, 4, dx);
        CGEventSetDoubleValueField(event, 5, 0.0);
        CGEventPost(0, event);
        CFRelease(event);
    }
    Ok(())
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum End {
    Boundary,
    PeerClose,
    ManagedStop,
}

async fn wait_visible(expected: bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(2), async {
        while visible() != expected {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .with_context(|| format!("WindowServer did not report visible={expected}"))
}

fn post_local_key(code: u16, down: bool) -> Result<()> {
    // SAFETY: a test-only event from a separate process on the disposable host.
    // The worker's own tagged injection is recognizable by its existing tap.
    unsafe {
        let event = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
        ensure!(!event.is_null(), "cannot create test keyboard event");
        CGEventPost(0, event);
        CFRelease(event);
    }
    Ok(())
}

fn key_held(code: u16) -> bool {
    // SAFETY: read-only query of the CoreGraphics session key state.
    unsafe { CGEventSourceKeyState(0, code) }
}

async fn wait_key(code: u16, down: bool) -> Result<()> {
    tokio::time::timeout(Duration::from_millis(500), async {
        while key_held(code) != down {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("host did not expose the expected test key state")
}

async fn wait_worker(worker: &mut Worker) -> Result<()> {
    loop {
        if let Some(status) = worker.0.try_wait()? {
            ensure!(
                status.success() && visible(),
                "worker exited without restoring the host"
            );
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn create_fixture() -> Result<(Temporary, PathBuf, PathBuf, quinn::Endpoint)> {
    let suffix = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "linko-hosted-worker-{}-{suffix}",
        std::process::id()
    ));
    std::fs::create_dir(&path)?;
    let temp = Temporary(path);
    let source_dir = temp.0.join("source");
    let target_dir = temp.0.join("target");
    let source = transport::Identity::create(&source_dir)?;
    let target = transport::Identity::create(&target_dir)?;
    let endpoint = transport::endpoint("127.0.0.1:0".parse()?, &target, &source.certificate)?;
    Ok((temp, source_dir, target_dir, endpoint))
}

async fn idle_with_lease(tx: &mut quinn::SendStream, rx: &mut quinn::RecvStream) -> Result<()> {
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        transport::send(tx, &Message::Ping { lease: 1 }).await?;
        ensure!(matches!(
            transport::receive(rx).await?,
            Message::Pong { lease: 1 }
        ));
    }
    Ok(())
}

async fn handoff_on_receiver(tx: &mut quinn::SendStream, rx: &mut quinn::RecvStream) -> Result<()> {
    let layout = peerglide_platform::read_display_layout()?;
    let bounds = layout
        .displays()
        .iter()
        .find(|display| display.id == layout.primary())
        .context("missing primary display")?
        .bounds;
    let width = bounds.right - bounds.left - 1.0;
    let point = Point {
        x: bounds.left + width * 0.4,
        y: (bounds.top + bounds.bottom) * 0.5,
    };
    idle_with_lease(tx, rx).await.context("before handoff")?;
    move_cursor(point, 4.0)?;
    let Message::PointerStop { lease: 1, request } = transport::receive(rx).await? else {
        bail!("receiving worker did not request an idle handoff");
    };
    transport::send(
        tx,
        &Message::PointerStopped {
            lease: 1,
            request,
            accepted: true,
        },
    )
    .await?;
    ensure!(matches!(
        transport::receive(rx).await?,
        Message::PointerLocal { lease: 1, request: id } if id == request
    ));
    move_cursor(point, 4.0)?;
    idle_with_lease(tx, rx).await.context("after handoff")?;
    transport::send(
        tx,
        &Message::PointerReturn {
            lease: 1,
            request,
            attempt: 1,
        },
    )
    .await?;
    let Message::PointerReady {
        lease: 1,
        request: id,
        attempt: 1,
        position: Some([x, _]),
    } = transport::receive(rx).await?
    else {
        bail!("worker did not return a local cursor anchor");
    };
    ensure!(id == request && (x - 0.4).abs() * width <= 2.0);
    transport::send(
        tx,
        &Message::PointerResume {
            request,
            attempt: 1,
            cursor: Motion {
                lease: 1,
                sequence: 1,
                x: 0.7,
                y: 0.5,
            },
        },
    )
    .await?;
    tokio::time::timeout(Duration::from_millis(500), async {
        while !peerglide_platform::cursor_position()
            .is_some_and(|[x, _]| (x - bounds.left - width * 0.7).abs() <= 2.0)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("resumed motion did not reach the macOS cursor")?;
    println!("mac worker: negotiated stop, local cursor anchor and resumed movement observed");
    Ok(())
}

async fn keyboard_on_receiving_worker(mutual: bool, handoff: bool) -> Result<()> {
    const F13: u16 = 105;
    const F14: u16 = 107;
    const F13_HID: u16 = 0x68;
    ensure!(!key_held(F13) && !key_held(F14), "test keys already held");
    let (_temp, source, target, endpoint) = create_fixture()?;
    let mut worker = Worker(
        Command::new(env!("CARGO_BIN_EXE_peerglide"))
            .arg("connect")
            .arg(endpoint.local_addr()?.to_string())
            .arg("--identity")
            .arg(source)
            .arg("--peer-cert")
            .arg(target.join("node.crt.der"))
            .args([
                "--bind",
                "127.0.0.1:0",
                "--native",
                "--managed",
                "--allow-control",
                "--shared-keyboard",
            ])
            .args(handoff.then_some("--pointer-handoff"))
            .stdin(Stdio::piped())
            .spawn()?,
    );
    let peer = endpoint
        .accept()
        .await
        .context("keyboard worker did not connect")?
        .accept()?
        .await?;
    let (mut tx, mut rx) = peer.accept_bi().await?;
    let mut hello = [0; peerglide_protocol::MAX_FRAME];
    let hello = transport::receive_frame(&mut rx, &mut hello).await?;
    ensure!(
        input_hello::offers(hello).shared_keyboard,
        "worker did not offer keyboard sharing"
    );
    ensure!(input_hello::offers(hello).pointer_stop == handoff);
    let capabilities =
        InputCapabilities::new(&[F13_HID], true, 0, false).map_err(anyhow::Error::msg)?;
    transport::send_frame(
        &mut tx,
        &input_hello::encode_hello(
            &capabilities,
            input_hello::Offers {
                diagnostics: false,
                shared_keyboard: mutual,
                pointer_stop: handoff,
            },
        )?,
    )
    .await?;
    let lease = 1;
    println!("mac worker: keyboard handshake mutual={mutual} handoff={handoff}");
    transport::send(
        &mut tx,
        &Message::Acquire {
            lease,
            edge: Edge::Right,
            along: 0.5,
        },
    )
    .await?;
    ensure!(
        matches!(
            transport::receive(&mut rx).await?,
            Message::Granted { lease: 1 }
        ),
        "worker did not grant receive control"
    );
    if handoff {
        handoff_on_receiver(&mut tx, &mut rx).await?;
    }
    if !mutual {
        post_local_key(F14, true)?;
        let release = transport::receive(&mut rx).await;
        post_local_key(F14, false)?;
        ensure!(
            matches!(release?, Message::Release { lease: 1, .. }),
            "one-sided offer changed the old receiving takeover"
        );
    } else {
        // Two sources hold the same key, and a second physical key demonstrates
        // that the local path reached the system without ending receive control.
        transport::send(
            &mut tx,
            &Message::Input {
                lease,
                event: Input::Key {
                    usage: F13_HID,
                    down: true,
                },
                cursor: Motion {
                    lease,
                    sequence: if handoff { 2 } else { 1 },
                    x: 0.3,
                    y: 0.5,
                },
            },
        )
        .await?;
        wait_key(F13, true).await?;
        post_local_key(F13, true)?;
        post_local_key(F14, true)?;
        let result: Result<()> = async {
            wait_key(F14, true).await?;
            post_local_key(F14, false)?;
            wait_key(F14, false).await?;
            let next = if handoff { 3 } else { 2 };
            for (sequence, down) in [(next, false), (next + 1, true)] {
                transport::send(
                    &mut tx,
                    &Message::Input {
                        lease,
                        event: Input::Key {
                            usage: F13_HID,
                            down,
                        },
                        cursor: Motion {
                            lease,
                            sequence,
                            x: 0.3,
                            y: 0.5,
                        },
                    },
                )
                .await?;
                transport::send(&mut tx, &Message::Ping { lease }).await?;
                ensure!(
                    matches!(
                        transport::receive(&mut rx).await?,
                        Message::Pong { lease: 1 }
                    ),
                    "typing on the receiving computer ended the lease"
                );
                ensure!(key_held(F13), "remote release cleared the held local key");
            }
            println!("mac worker: both ownership transitions acknowledged, closing peer");
            peer.close(0u8.into(), b"hosted keyboard peer closed");
            wait_worker(&mut worker).await?;
            ensure!(
                key_held(F13),
                "disconnect released the still-held local key"
            );
            Ok(())
        }
        .await;
        post_local_key(F14, false)?;
        post_local_key(F13, false)?;
        wait_key(F13, false).await?;
        result?;
        println!("mac worker: both keyboards reached the target and physical Up remained local after disconnect");
        return Ok(());
    }
    peer.close(0u8.into(), b"hosted legacy keyboard peer closed");
    wait_worker(&mut worker).await?;
    println!("mac worker: one-sided keyboard offer retained the old takeover");
    Ok(())
}

async fn exercise(end: End, stage: &std::cell::Cell<&'static str>) -> Result<()> {
    let (_temp, source_dir, target_dir, endpoint) = create_fixture()?;
    let source_cert = transport::read_certificate(&source_dir.join("node.crt.der"))?;
    let mut worker = Worker(
        Command::new(env!("CARGO_BIN_EXE_peerglide"))
            .arg("connect")
            .arg(endpoint.local_addr()?.to_string())
            .arg("--identity")
            .arg(source_dir)
            .arg("--peer-cert")
            .arg(target_dir.join("node.crt.der"))
            .args(["--bind", "127.0.0.1:0", "--native", "--managed"])
            .stdin(Stdio::piped())
            .spawn()?,
    );
    let peer = endpoint
        .accept()
        .await
        .context("source worker did not connect")?
        .accept()?
        .await?;
    transport::verify_peer(&peer, &source_cert)?;
    let (mut tx, mut rx) = peer.accept_bi().await?;
    ensure!(
        matches!(
            transport::receive(&mut rx).await?,
            Message::Hello {
                version: VERSION,
                ..
            }
        ),
        "worker did not send the v5 Hello"
    );
    let capabilities = InputCapabilities::new(&[], true, 0, false).map_err(anyhow::Error::msg)?;
    transport::send(
        &mut tx,
        &Message::Hello {
            version: VERSION,
            capabilities,
        },
    )
    .await?;

    let layout = peerglide_platform::read_display_layout()?;
    let bounds = layout
        .displays()
        .iter()
        .find(|display| display.id == layout.primary())
        .context("host primary display unavailable")?
        .bounds;
    let center = Point {
        x: (bounds.left + bounds.right) * 0.5,
        y: (bounds.top + bounds.bottom) * 0.5,
    };
    let edge = Point {
        x: bounds.right - 1.0,
        y: center.y,
    };
    stage.set("edge to Acquire");
    let drive_edge = async {
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            move_cursor(center, 0.0)?;
            tokio::time::sleep(Duration::from_millis(30)).await;
            move_cursor(edge, 30.0)?;
        }
    };
    let message = tokio::select! {
        message = transport::receive(&mut rx) => message?,
        result = drive_edge => {
            let result: Result<()> = result;
            result?;
            bail!("hosted cursor drive stopped")
        }
    };
    let Message::Acquire {
        lease,
        edge: Edge::Right,
        ..
    } = message
    else {
        bail!("hosted native edge motion did not request control")
    };
    stage.set("Granted to hidden cursor");
    ensure!(visible(), "worker hid the cursor before Granted");
    transport::send(&mut tx, &Message::Granted { lease }).await?;
    wait_visible(false).await?;

    // Wait a turn after the native visibility change: routing can commit only
    // after the owning thread acknowledges that the effect has settled.
    tokio::time::sleep(Duration::from_millis(100)).await;
    stage.set("hidden cursor to first motion datagram");
    move_cursor(edge, 40.0)?;
    let packet = peer.read_datagram().await?;
    let motion: Motion = decode(&packet).map_err(anyhow::Error::msg)?;
    ensure!(
        motion.lease == lease && motion.sequence == 1 && !visible(),
        "worker sent first motion without a matching hidden cursor"
    );

    match end {
        End::Boundary => {
            stage.set("return motion to Release");
            move_cursor(edge, -120.0)?;
            loop {
                match transport::receive(&mut rx).await? {
                    Message::Ping { lease } => {
                        transport::send(&mut tx, &Message::Pong { lease }).await?
                    }
                    Message::Release {
                        lease: returned,
                        cursor: Some(_),
                    } if returned == lease => break,
                    _ => bail!("unexpected message while waiting for edge return"),
                }
            }
            stage.set("Release to visible cursor");
            wait_visible(true).await?;
        }
        End::PeerClose => peer.close(0u8.into(), b"hosted peer closed"),
        End::ManagedStop => {}
    }
    stage.set("worker shutdown and cursor restoration");
    if !matches!(end, End::PeerClose) {
        worker
            .0
            .stdin
            .as_mut()
            .context("managed stop pipe unavailable")?
            .write_all(b"stop\n")?;
    }
    wait_visible(true).await?;
    wait_worker(&mut worker).await?;
    println!("mac worker: {end:?} received first motion with cursor hidden and restored on exit");
    Ok(())
}

#[tokio::test]
async fn hosted_worker_waits_for_cursor_and_restores_across_session_endings() -> Result<()> {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Ok(());
    }
    for end in [End::Boundary, End::PeerClose, End::ManagedStop] {
        let stage = std::cell::Cell::new("worker startup and handshake");
        tokio::time::timeout(Duration::from_secs(12), exercise(end, &stage))
            .await
            .with_context(|| format!("timed out testing {end:?} at {}", stage.get()))?
            .with_context(|| format!("{end:?} on the real worker"))?;
    }
    for (mutual, handoff) in [(true, true), (true, false), (false, false)] {
        tokio::time::timeout(
            Duration::from_secs(12),
            keyboard_on_receiving_worker(mutual, handoff),
        )
        .await
        .with_context(|| format!("worker timeout mutual={mutual} handoff={handoff}"))??;
    }
    Ok(())
}
