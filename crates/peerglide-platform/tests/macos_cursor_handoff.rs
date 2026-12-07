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
            capture.restore_at_boundary(first)? && visible(),
            "edge return did not restore the cursor"
        );
        println!("mac cursor host: native receipt before commit and edge return restored");

        let second = request(&capture).await?;
        ensure!(second != first, "outbound restoration reused a generation");
        // This is the shutdown path used by the worker after releasing input
        // for both connected stop and closed connections.
        capture.shutdown()?;
        ensure!(visible(), "capture shutdown did not restore the cursor");
        drop(capture);
        println!("mac cursor host: capture shutdown restored");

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
