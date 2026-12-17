//! CI-only paired signaling for the pinned native H.264 loopback fixture.
use anyhow::{ensure, Context, Result};
use peerglide_transport::{
    viewing::{Listener, Window},
    Identity,
};
use std::{
    io::{Read, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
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

struct Worker(Child);

impl Worker {
    fn start(probe: &std::ffi::OsStr) -> Result<Self> {
        let child = Command::new(probe)
            .arg("--paired")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        Ok(Self(child))
    }

    fn pipes(&mut self, role: u32) -> Result<Pipes> {
        let mut tx = self.0.stdin.take().context("missing input")?;
        tx.write_all(&role.to_ne_bytes())?;
        let rx = self.0.stdout.take().context("missing output")?;
        Ok((tx, rx))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

type Pipes = (ChildStdin, ChildStdout);

fn done(rx: &mut ChildStdout) -> Result<()> {
    let mut byte = [0];
    rx.read_exact(&mut byte)?;
    ensure!(byte == *b"D");
    Ok(())
}

async fn exchange(mut source: Pipes, viewer_pipes: Option<Pipes>) -> Result<()> {
    let (source, offer) = tokio::task::spawn_blocking(move || {
        let offer = read(&mut source.1)?;
        Ok::<_, anyhow::Error>((source, offer))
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
    let (mut target_io, source_io) = match viewer_pipes {
        Some(pipes) => (pipes, Some(source)),
        None => (source, None),
    };
    let watch = right.watch(target, window, |received| async move {
        tokio::task::spawn_blocking(move || {
            write(&mut target_io.0, &received)?;
            let answer = read(&mut target_io.1)?;
            return_tx
                .send(target_io)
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
        if let Some((mut encoder, mut events)) = source_io {
            write(&mut encoder, &reply)?;
            done(&mut events)?;
            done(&mut rx)?;
            tx.write_all(b"Q")?;
            encoder.write_all(b"Q")?;
            ensure!(events.read(&mut [0])? == 0);
        } else {
            write(&mut tx, &reply)?;
        }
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
    for split in [false, true] {
        let mut encoder = Worker::start(&probe)?;
        let mut decoder = split.then(|| Worker::start(&probe)).transpose()?;
        let source = encoder.pipes(if split { 0x51575053 } else { 0x5157504c })?;
        let target = decoder.as_mut().map(|w| w.pipes(0x51575056)).transpose()?;
        tokio::time::timeout(Duration::from_secs(45), exchange(source, target)).await??;
        for worker in std::iter::once(&mut encoder).chain(decoder.iter_mut()) {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(status) = worker.0.try_wait()? {
                        ensure!(status.success(), "native H.264 fixture failed: {status}");
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
        }
        println!("Paired QUIC, native H.264 decode and close passed. Split={split}");
    }
    Ok(())
}
