#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Ok(());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(peerglide_platform::run_macos_cursor_host(mac::verify()))
}

#[cfg(target_os = "macos")]
mod mac {
    use anyhow::{bail, ensure, Result};
    use peerglide_platform::{
        capture, capture_event_channel, now_ms, CaptureCommit, CaptureEpoch, CaptureRoute,
        CaptureSession,
    };
    use std::time::Duration;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGCursorIsVisible() -> u32;
    }

    fn visible() -> bool {
        // SAFETY: read-only WindowServer query on the test executable's main thread.
        (unsafe { CGCursorIsVisible() }) != 0
    }

    async fn request(capture: &CaptureSession) -> Result<CaptureEpoch> {
        ensure!(visible(), "expected a visible local cursor before grant");
        let Some(CaptureRoute::Local(local)) = capture.gate.route() else {
            bail!("expected local capture before grant");
        };
        let token = capture
            .gate
            .prepare_commit(local)
            .ok_or_else(|| anyhow::anyhow!("cannot arm native source"))?;
        let deadline = now_ms() + 900;
        ensure!(
            capture.begin_routed_from(token, deadline, 0.5, 0.5)? == CaptureCommit::Retry
                && capture.gate.route() == Some(CaptureRoute::Local(local))
                && visible(),
            "source left Local before the AppKit receipt"
        );
        loop {
            match capture.begin_routed_from(token, deadline, 0.5, 0.5)? {
                CaptureCommit::Committed(epoch) => {
                    ensure!(
                        !visible() && capture.gate.route() == Some(CaptureRoute::Remote(epoch)),
                        "source committed before the native cursor was hidden"
                    );
                    return Ok(epoch);
                }
                CaptureCommit::Retry if now_ms() < deadline => {}
                other => bail!("native cursor admission failed: {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub(super) async fn verify() -> Result<()> {
        let (tx, _events) = capture_event_channel();
        let mut capture = capture(tx, peerglide_platform::input_capabilities())?;
        let first = request(&capture).await?;
        ensure!(
            capture.gate.source_cursor_hidden_at(first),
            "missing current Mac source cursor receipt"
        );
        // Cross the original grant deadline while the session keeps renewing.
        for _ in 0..12 {
            capture.gate.refresh();
            tokio::time::sleep(Duration::from_millis(100)).await;
            ensure!(
                capture.gate.source_cursor_hidden_at(first) && !visible(),
                "Mac source lost its cursor during renewal"
            );
        }
        let off_thread = capture.gate.clone();
        ensure!(
            !std::thread::spawn(move || off_thread.source_cursor_hidden_at(first))
                .join()
                .map_err(|_| anyhow::anyhow!("off-thread receipt query panicked"))?,
            "a thread without the Mac host confirmed the cursor"
        );
        ensure!(
            capture.gate.source_cursor_hidden_at(first),
            "off-thread query changed the current cursor owner"
        );
        ensure!(
            capture.restore_at_boundary(first)?
                && visible()
                && !capture.gate.source_cursor_hidden_at(first),
            "edge return did not restore the cursor and retire the receipt"
        );
        println!("mac cursor host: native receipt before commit and edge return restored");

        // No release or shutdown: loss of renewal must retire the owner itself.
        let expired = request(&capture).await?;
        let deadline = now_ms() + 2_000;
        while now_ms() < deadline {
            if matches!(capture.gate.route(), Some(CaptureRoute::Local(_))) && visible() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        ensure!(
            matches!(capture.gate.route(), Some(CaptureRoute::Local(_)))
                && visible()
                && !capture.gate.source_cursor_hidden_at(expired),
            "Mac source failed to restore local control after expiry"
        );
        println!("mac cursor host: renewal held, expiry restored local control");

        // The host restores visibility independently. The session still owes
        // the original return position before another grant may be armed.
        let Some(CaptureRoute::Local(local)) = capture.gate.route() else {
            bail!("source did not stay local after expiry");
        };
        ensure!(
            capture.gate.prepare_commit(local).is_none(),
            "new grant admitted before session cleanup"
        );
        capture.restore_checked()?;
        let second = request(&capture).await?;
        ensure!(second != expired, "expired cursor generation was reused");
        ensure!(second != first, "outbound restoration reused a generation");
        ensure!(
            !capture.gate.source_cursor_hidden_at(first)
                && capture.gate.source_cursor_hidden_at(second),
            "an old receipt was accepted or invalidated the replacement"
        );
        // This is the shutdown path used by the worker after releasing input
        // for both connected stop and closed connections.
        capture.shutdown()?;
        ensure!(
            visible() && !capture.gate.source_cursor_hidden_at(second),
            "capture shutdown did not restore the cursor and retire the receipt"
        );
        drop(capture);
        println!("mac cursor host: source receipt current-only, wrong thread rejected, shutdown restored");

        let (tx, _next_events) = capture_event_channel();
        let capture = peerglide_platform::capture(tx, peerglide_platform::input_capabilities())?;
        request(&capture).await?;
        // The original capture owner restores in Drop before the host exits.
        drop(capture);
        ensure!(visible(), "worker exit cleanup did not restore the cursor");
        println!("mac cursor host: worker exit restored");
        Ok(())
    }
}
