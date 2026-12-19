//! Test-only observation in the existing Native capture and receive paths.
use crate::{ReceiveAck, ReceiveDriver, ReceiveError, ReceivePoint, ReceiveSnapshot};
use anyhow::{ensure, Context, Result};
use peerglide_protocol::Input;
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

const HANDOFF_IDLE_MS: u64 = 500;

/// The hosted tests advance one logical clock for both input paths. The real
/// driver deadlines, permission checks and recovery remain on their own clock.
#[derive(Default)]
pub(super) struct Probe {
    #[cfg(target_os = "macos")]
    pub(super) pointer_max_us: [AtomicU64; 5],
    #[cfg(target_os = "macos")]
    pub(super) pointer_last_us: [AtomicU64; 5],
    #[cfg(target_os = "macos")]
    pub(super) display_call: AtomicU64,
    #[cfg(target_os = "macos")]
    pub(super) display_max_us: [AtomicU64; 3],
    #[cfg(target_os = "macos")]
    pub(super) display_last_us: [AtomicU64; 3],
    #[cfg(target_os = "macos")]
    pub(super) display_checks: AtomicU64,
    #[cfg(target_os = "macos")]
    pub(super) active_queries: AtomicU64,
    #[cfg(target_os = "macos")]
    pub(super) replay_slow_display: AtomicBool,
    #[cfg(target_os = "macos")]
    pub(super) hold_query: AtomicBool,
    #[cfg(target_os = "macos")]
    pub(super) query_waiting: AtomicBool,
    #[cfg(target_os = "macos")]
    pub(super) pointer_posts: AtomicU64,
    now_ms: AtomicU64,
    last_motion_ms: AtomicU64,
    dragging: AtomicBool,
    // One writer on the native worker. The low bit records the last decision.
    report: AtomicU64,
}

impl Probe {
    pub(super) fn reset(&self) {
        self.last_motion_ms.store(0, Ordering::Relaxed);
        self.dragging.store(false, Ordering::Relaxed);
    }

    pub(super) fn remote_moved(&self) {
        self.last_motion_ms
            .store(self.now_ms.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    pub(super) fn set_dragging(&self, held: bool) {
        self.dragging.store(held, Ordering::Relaxed);
    }

    pub(super) fn local_motion(&self, dx: f64, dy: f64) {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return;
        }
        let now = self.now_ms.load(Ordering::Relaxed);
        let last = self.last_motion_ms.load(Ordering::Relaxed);
        let eligible = last != 0
            && now.saturating_sub(last) >= HANDOFF_IDLE_MS
            && !self.dragging.load(Ordering::Relaxed);
        let previous = self.report.load(Ordering::Relaxed) & !1;
        self.report
            .store(previous + 2 + u64::from(eligible), Ordering::Release);
    }
}

pub(super) async fn exercise(
    driver: &mut ReceiveDriver,
    probe: &Probe,
    mut local_move: impl AsyncFnMut() -> Result<()>,
) -> Result<()> {
    let phase = || {
        format!(
            "eligibility post at {} ms",
            probe.now_ms.load(Ordering::Relaxed)
        )
    };
    let epoch = driver.begin().await.context("eligibility begin")?;
    let center = ReceivePoint { x: 0.5, y: 0.5 };
    let right = ReceivePoint { x: 0.6, y: 0.5 };
    let left = ReceivePoint { x: 0.4, y: 0.5 };
    probe.now_ms.store(10, Ordering::Relaxed);
    assert_eq!(
        driver.pointer(epoch, center).await.with_context(phase)?,
        ReceiveAck::Submitted
    );
    candidate(probe, &mut local_move, 20, false).await?;

    probe.now_ms.store(100, Ordering::Relaxed);
    assert_eq!(
        driver.pointer(epoch, right).await.with_context(phase)?,
        ReceiveAck::Submitted
    );
    candidate(probe, &mut local_move, 599, false).await?;
    // A repeat of the same position and a heartbeat are not new movement.
    assert!(driver.heartbeat(epoch));
    assert_eq!(
        driver.pointer(epoch, right).await.with_context(phase)?,
        ReceiveAck::Submitted
    );
    candidate(probe, &mut local_move, 600, true).await?;

    probe.now_ms.store(610, Ordering::Relaxed);
    assert_eq!(
        driver.pointer(epoch, left).await.with_context(phase)?,
        ReceiveAck::Submitted
    );
    candidate(probe, &mut local_move, 900, false).await?;
    probe.now_ms.store(1000, Ordering::Relaxed);
    assert_eq!(
        driver.pointer(epoch, right).await.with_context(phase)?,
        ReceiveAck::Submitted
    );
    candidate(probe, &mut local_move, 1110, false).await?;

    assert_eq!(
        driver
            .input(
                epoch,
                Input::Button {
                    button: 1,
                    down: true,
                },
                right,
            )
            .await
            .context("drag press")?,
        ReceiveAck::Submitted
    );
    candidate(probe, &mut local_move, 1500, false).await?;
    assert_eq!(
        driver
            .input(
                epoch,
                Input::Button {
                    button: 1,
                    down: false,
                },
                right,
            )
            .await
            .context("drag release")?,
        ReceiveAck::Submitted
    );
    candidate(probe, &mut local_move, 1501, true).await?;
    assert_eq!(driver.snapshot(epoch), ReceiveSnapshot::Active);

    let ack = driver.release(epoch, None).await.context("epoch release")?;
    ensure!(ack != ReceiveAck::RecoveryRequired);
    tokio::time::timeout(Duration::from_millis(500), async {
        while driver.snapshot(epoch) != ReceiveSnapshot::Retired {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    })
    .await?;
    let fresh = driver.begin().await.context("eligibility fresh begin")?;
    assert_eq!(
        driver.pointer(fresh, center).await.with_context(phase)?,
        ReceiveAck::Submitted
    );
    assert_eq!(driver.pointer(epoch, left).await, Err(ReceiveError::Stale));
    candidate(probe, &mut local_move, 2100, false).await?;
    assert_eq!(driver.snapshot(fresh), ReceiveSnapshot::Active);
    let ack = driver.release(fresh, None).await.context("fresh release")?;
    ensure!(ack != ReceiveAck::RecoveryRequired);
    Ok(())
}

async fn candidate(
    probe: &Probe,
    local_move: &mut impl AsyncFnMut() -> Result<()>,
    now_ms: u64,
    expected: bool,
) -> Result<()> {
    let before = probe.report.load(Ordering::Acquire);
    probe.now_ms.store(now_ms, Ordering::Relaxed);
    local_move().await?;
    let report = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let report = probe.report.load(Ordering::Acquire);
            if report != before {
                break report;
            }
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    })
    .await?;
    ensure!(
        (report & 1 != 0) == expected,
        "wrong mouse handoff eligibility at {now_ms} ms"
    );
    Ok(())
}

#[test]
fn invalid_motion_does_not_report_a_handoff_candidate() {
    let probe = Probe::default();
    for (dx, dy) in [(0.0, -0.0), (f64::NAN, 1.0), (1.0, f64::INFINITY)] {
        probe.local_motion(dx, dy);
        assert_eq!(probe.report.load(Ordering::Acquire), 0);
    }
}
