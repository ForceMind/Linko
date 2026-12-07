#![cfg(target_os = "macos")]

use anyhow::{bail, ensure, Context, Result};
use peerglide_protocol::{decode, Edge, InputCapabilities, Message, Motion, VERSION};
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

async fn exercise(end: End) -> Result<()> {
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
    transport::verify_peer(&peer, &source.certificate)?;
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
    ensure!(visible(), "worker hid the cursor before Granted");
    transport::send(&mut tx, &Message::Granted { lease }).await?;
    wait_visible(false).await?;

    // Wait a turn after the native visibility change: routing can commit only
    // after the owning thread acknowledges that the effect has settled.
    tokio::time::sleep(Duration::from_millis(100)).await;
    move_cursor(edge, 40.0)?;
    let packet = peer.read_datagram().await?;
    let motion: Motion = decode(&packet).map_err(anyhow::Error::msg)?;
    ensure!(
        motion.lease == lease && motion.sequence == 1 && !visible(),
        "worker sent first motion without a matching hidden cursor"
    );

    match end {
        End::Boundary => {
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
                    other => bail!("unexpected control while waiting for edge return: {other:?}"),
                }
            }
            wait_visible(true).await?;
        }
        End::PeerClose => peer.close(0u8.into(), b"hosted peer closed"),
        End::ManagedStop => {}
    }
    if !matches!(end, End::PeerClose) {
        worker
            .0
            .stdin
            .as_mut()
            .context("managed stop pipe unavailable")?
            .write_all(b"stop\n")?;
    }
    wait_visible(true).await?;
    loop {
        if let Some(status) = worker.0.try_wait()? {
            ensure!(
                status.success() && visible(),
                "worker exited without restoring the host"
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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
        tokio::time::timeout(Duration::from_secs(12), exercise(end))
            .await
            .with_context(|| format!("timed out testing {end:?} on the real worker"))?
            .with_context(|| format!("{end:?} on the real worker"))?;
    }
    Ok(())
}
