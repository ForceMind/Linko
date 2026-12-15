//! Run on the AppKit main thread. Never touch a developer's clipboard.
fn main() -> anyhow::Result<()> {
    #[cfg(any(windows, target_os = "macos"))]
    if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
        && std::env::args_os().len() == 1
    {
        hosted::run()?;
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
mod hosted {
    use anyhow::{bail, ensure, Context, Result};
    use peerglide_platform::clipboard::NativeClipboard;
    use peerglide_transport::{
        clipboard_worker::{
            self as clip, Classification, Event, Job, LocalPayload, LocalText, Mode, Origin,
            TextOutcome,
        },
        data::ReceiveBind,
        Identity,
    };
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    const PNG: [u8; 70] = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x10,
        0x54, 0x32, 0xfe, 0x0f, 0x00, 0x02, 0x14, 0x01, 0x66, 0x04, 0xe0, 0xde, 0x7f, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn next(job: &mut Job) -> Result<Event> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(event) = job.poll() {
                return Ok(event);
            }
            ensure!(Instant::now() < deadline, "clipboard worker timeout");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn run() -> Result<()> {
        let mut clipboard = NativeClipboard::new()?;
        for mode in [Mode::Text, Mode::Image] {
            let revision = clipboard.revision().context("missing clipboard revision")?;
            let begin = || {
                let source = Identity::generate()?;
                let target = Identity::generate()?;
                let pin = target.certificate.clone();
                let mut rx = clip::receive(
                    ReceiveBind::Explicit("127.0.0.1:0".parse()?),
                    target,
                    source.certificate.clone(),
                    Some(revision),
                    mode,
                    Arc::new(|| {}),
                )?;
                let Event::Listening(addr) = next(&mut rx)? else {
                    bail!("no listener");
                };
                let payload = match mode {
                    Mode::Text => LocalPayload::Text(LocalText {
                        text: "屏跃".into(),
                        classification: Classification::ShareableText,
                        origin: Origin::Local,
                    }),
                    Mode::Image => LocalPayload::Image {
                        png: PNG.to_vec(),
                        origin: Origin::Local,
                    },
                };
                let mut tx = clip::send(addr, source, pin, payload, false, Arc::new(|| {}))?;
                let Event::Pending(pending) = next(&mut rx)? else {
                    bail!("no pending decision");
                };
                ensure!(matches!(
                    (mode, next(&mut tx)?),
                    (Mode::Text, Event::PeerReceived) | (Mode::Image, Event::WaitingForImageResult)
                ));
                Ok::<_, anyhow::Error>((tx, rx, pending))
            };

            let (mut tx, mut rx, stale) = begin()?;
            tx.stop();
            ensure!(matches!(next(&mut tx)?, Event::Stopped));
            ensure!(matches!(next(&mut rx)?, Event::Disconnected));
            ensure!(stale.import(&mut clipboard).is_err());
            ensure!(clipboard.revision() == Some(revision));
            let (mut late_tx, mut late_rx, late) = begin()?;
            for accept in [false, true] {
                let (mut tx, mut rx, pending) = begin()?;
                let (completion, expected) = if accept {
                    (pending.import(&mut clipboard)?, TextOutcome::Submitted)
                } else {
                    (pending.decline()?, TextOutcome::Declined)
                };
                rx.complete(completion)?;
                for job in [&mut rx, &mut tx] {
                    let Event::Finished { outcome, .. } = next(job)? else {
                        bail!("missing receipt");
                    };
                    ensure!(outcome == expected, "unexpected receipt");
                }
                if !accept {
                    ensure!(clipboard.revision() == Some(revision));
                }
            }
            let updated = clipboard.revision().context("lost revision")?;
            ensure!(updated != revision);
            late_rx.complete(late.import(&mut clipboard)?)?;
            for job in [&mut late_rx, &mut late_tx] {
                ensure!(matches!(
                    next(job)?,
                    Event::Finished {
                        outcome: TextOutcome::Changed,
                        ..
                    }
                ));
            }
            ensure!(clipboard.revision() == Some(updated));
            match mode {
                Mode::Text => {
                    let item = clipboard.snapshot()?.context("missing imported text")?;
                    ensure!(
                        item.origin == Origin::Imported && item.text == "屏跃",
                        "native text mismatch"
                    );
                }
                Mode::Image => {
                    let item = clipboard
                        .image_snapshot()?
                        .context("missing imported PNG")?;
                    ensure!(
                        item.origin == Origin::Imported && item.png.starts_with(&PNG[..8]),
                        "native image mismatch"
                    );
                }
            }
        }
        println!("PASS: native clipboard text and PNG, disconnect, decline and import");
        Ok(())
    }
}
