//! A fresh pair of anonymous pipes for one explicitly approved local output.
use super::{audio, drive, SAMPLES};
use anyhow::{ensure, Context, Result};
use peerglide_protocol::audio::Frame;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{future::Future, num::NonZeroU64, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::mpsc,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_millis(500);

fn host() -> Result<std::path::PathBuf> {
    let hash = option_env!("LINKO_MIC_HOST_SHA256").context("microphone host unavailable")?;
    let exe = std::env::current_exe()?.canonicalize()?;
    let name = if cfg!(windows) {
        "linko-mic-host.exe"
    } else {
        "linko-mic-host"
    };
    let path = exe.parent().context("missing host directory")?.join(name);
    ensure!(path.is_file() && !path.is_symlink() && path.canonicalize()? == path);
    let digest = Sha256::digest(std::fs::read(&path)?);
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(hex, "{byte:02x}")?;
    }
    ensure!(hex == hash, "unexpected microphone host");
    Ok(path)
}

/// Probe the pinned host without opening a microphone session.
pub async fn probe() -> Result<()> {
    let mut command = Command::new(host()?);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let status = timeout(
        Duration::from_secs(3),
        command
            .arg("--probe")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await??;
    ensure!(status.success(), "virtual microphone unavailable");
    Ok(())
}

/// The owner supplies a new generation after local virtual output approval.
/// Revocation, peer loss or cancellation drops the child, including pending I/O.
pub async fn after_consent(
    session: audio::Session,
    generation: NonZeroU64,
    stop: impl Future<Output = std::io::Result<()>>,
) -> Result<u64> {
    session.check_microphone_playback()?;
    let mut command = Command::new(host()?);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut tx = child.stdin.take().context("missing microphone input")?;
    let mut rx = child.stdout.take().context("missing microphone receipt")?;
    let (send, mut receive) = mpsc::channel::<(std::time::Instant, [i16; SAMPLES])>(1);
    let route = drive(&session, stop, |samples| {
        if send.capacity() == 0 {
            return Ok(false);
        }
        send.try_send((std::time::Instant::now(), *samples))
            .map_err(|_| anyhow::anyhow!("microphone host unavailable"))?;
        Ok(true)
    });
    let receipts = AtomicU64::new(0);
    let pump = async {
        let owner = generation.get().to_le_bytes();
        timeout(DEADLINE, async {
            tx.write_all(b"PGM1").await?;
            tx.write_all(&owner).await?;
            ensure!(rx.read_u8().await? == b'R');
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let mut sequence = 0u64;
        while let Some((when, samples)) = receive.recv().await {
            if when.elapsed() > Duration::from_millis(25) {
                continue;
            }
            session.check_microphone_playback()?;
            sequence = sequence.checked_add(1).context("microphone sequence")?;
            let frame = Frame { sequence, samples };
            let mut data = frame.encode().context("microphone format")?;
            let result = timeout(DEADLINE, async {
                tx.write_all(&owner).await?;
                tx.write_all(&data).await?;
                ensure!(rx.read_u64_le().await? == sequence);
                Ok::<_, anyhow::Error>(())
            })
            .await;
            data.fill(0);
            result??;
            receipts.store(sequence, Ordering::Relaxed);
        }
        anyhow::bail!("microphone queue closed")
    };
    let outcome = tokio::select! {
        biased;
        result = route => result.map(|()| receipts.load(Ordering::Relaxed)),
        _ = child.wait() => anyhow::bail!("microphone host removed"),
        result = pump => result,
    };
    // EOF lets the host revoke its generation, even when there is no next frame.
    drop(tx);
    timeout(DEADLINE, child.wait()).await??;
    outcome
}
