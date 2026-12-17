//! CI-only paired signaling for the pinned native H.264 loopback fixture.
use anyhow::{ensure, Context, Result};
use peerglide_transport::{
    viewing::{Listener, Window},
    Identity,
};
use std::{
    io::{Read, Write},
    process::{ChildStdin, ChildStdout, Command, Stdio},
    time::Duration,
};
use zeroize::Zeroizing;

fn read(pipe: &mut ChildStdout) -> Result<Zeroizing<Vec<u8>>> {
    let mut header = [0; 4];
    pipe.read_exact(&mut header)?;
    let len = u32::from_ne_bytes(header) as usize;
    ensure!((1..=32768).contains(&len));
    let mut data = Zeroizing::new(vec![0; len]);
    pipe.read_exact(&mut data)?;
    Ok(data)
}

fn write(pipe: &mut ChildStdin, data: &[u8]) -> Result<()> {
    ensure!((1..=32768).contains(&data.len()));
    pipe.write_all(&(data.len() as u32).to_ne_bytes())?;
    pipe.write_all(data)?;
    pipe.flush()?;
    Ok(())
}

async fn exchange(mut tx: ChildStdin, mut rx: ChildStdout) -> Result<()> {
    let (mut tx, mut rx, offer) = tokio::task::spawn_blocking(move || {
        tx.write_all(&0x5157504cu32.to_ne_bytes())?;
        let offer = read(&mut rx)?;
        Ok::<_, anyhow::Error>((tx, rx, offer))
    })
    .await??;
    let a = Identity::generate()?;
    let b = Identity::generate()?;
    let addr = "127.0.0.1:0".parse()?;
    let duration = Duration::from_secs(30);
    let left = Listener::bind(addr, &a, b.certificate.clone().into(), duration).await?;
    let right = Listener::bind(addr, &b, a.certificate.clone().into(), duration).await?;
    let target = left.local_addr()?;
    let window = Window {
        object: 1,
        generation: 2,
        view_epoch: 3,
        media_generation: 4,
    };
    let (return_tx, return_rx) = tokio::sync::oneshot::channel();
    let watch = right.watch(target, |received| async move {
        tokio::task::spawn_blocking(move || {
            write(&mut tx, &received)?;
            let answer = read(&mut rx)?;
            return_tx
                .send((tx, rx))
                .map_err(|_| anyhow::anyhow!("viewer stopped"))?;
            Ok(answer)
        })
        .await?
    });
    let ((sender, reply), (viewer, selected)) =
        tokio::try_join!(left.offer(window, &offer), watch)?;
    ensure!(selected == window);
    let (mut tx, mut rx) = return_rx.await?;
    let finish = tokio::task::spawn_blocking(move || {
        write(&mut tx, &reply)?;
        drop(tx);
        ensure!(rx.read(&mut [0])? == 0, "unexpected native record");
        Ok::<_, anyhow::Error>(())
    });
    tokio::select! {
        biased;
        _ = sender.ended() => anyhow::bail!("source retired"),
        _ = viewer.ended() => anyhow::bail!("viewer retired"),
        result = finish => result??,
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let probe = std::env::args_os().nth(1).context("missing probe")?;
    let mut child = Command::new(probe)
        .arg("--paired")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let tx = child.stdin.take().context("missing input")?;
    let rx = child.stdout.take().context("missing output")?;
    let result = tokio::time::timeout(Duration::from_secs(45), exchange(tx, rx)).await;
    if !matches!(result, Ok(Ok(()))) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result??;
    ensure!(status.success(), "native H.264 fixture failed");
    println!("Paired QUIC offer and answer, native H.264 decode and close passed.");
    Ok(())
}
