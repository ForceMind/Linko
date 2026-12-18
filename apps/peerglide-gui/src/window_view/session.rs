use super::{Control, State};
use anyhow::{ensure, Context, Result};
use peerglide_transport::{
    data::PeerPin,
    viewing::{Listener, Retirement, Window},
    Identity,
};
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

pub(super) fn dimensions(hd: bool) -> [usize; 2] {
    if hd {
        [1920, 1080]
    } else {
        [640, 480]
    }
}

pub(super) struct Frame {
    pub stamp: Instant,
    pub hd: bool,
    pub pixels: Vec<u8>,
}

const HD: Option<&str> = option_env!("LINKO_WINDOW_HD_SHA256");
const START: Duration = Duration::from_secs(10);
const LIMIT: Duration = Duration::from_secs(600);
const PICKER: Option<&str> = option_env!("LINKO_WINDOW_PICKER_SHA256");
const MEDIA: Option<&str> = option_env!("LINKO_WINDOW_LIVE_SHA256");
const DLL: Option<&str> = option_env!("LINKO_WGC_SHA256");

pub(super) fn available() -> bool {
    PICKER.is_some() && MEDIA.is_some() && (!cfg!(windows) || DLL.is_some())
}

fn verified(name: &str, hash: Option<&str>) -> Result<std::path::PathBuf> {
    use std::fmt::Write as _;
    let expected = hash.context("window component unavailable")?;
    let exe = std::env::current_exe()?.canonicalize()?;
    let path = exe.parent().context("missing directory")?.join(name);
    ensure!(path.is_file() && !path.is_symlink() && path.canonicalize()? == path);
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(std::fs::read(&path)?) {
        write!(hex, "{byte:02x}")?;
    }
    ensure!(hex == expected, "window component mismatch");
    Ok(path)
}

fn spawn(name: &str, hash: Option<&str>, media: bool) -> Result<Child> {
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut command = Command::new(verified(&name, hash)?);
    if media {
        if cfg!(windows) {
            verified("linko_wgc.dll", DLL)?;
        }
        command.arg("--paired");
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let diagnostics =
        cfg!(all(test, target_os = "macos")) && std::env::var_os("LINKO_MOTION_COUNTS").is_some();
    Ok(command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if diagnostics {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .spawn()?)
}

// Only the pinned Mac HD workers use local block framing. No peer-supplied sizes.
#[cfg(target_os = "macos")]
async fn read_hd_block(
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    frame: &mut [u8],
) -> Result<()> {
    #[link(name = "compression")]
    unsafe extern "C" {
        fn compression_decode_buffer(
            dst: *mut u8,
            capacity: usize,
            src: *const u8,
            length: usize,
            scratch: *mut std::ffi::c_void,
            algorithm: u32,
        ) -> usize;
    }
    let length = output.read_u32_le().await? as usize;
    ensure!((1..=frame.len()).contains(&length));
    if length == frame.len() {
        output.read_exact(frame).await?;
    } else {
        let mut packed = vec![0; length];
        output.read_exact(&mut packed).await?;
        const COMPRESSION_LZ4: u32 = 0x100;
        // SAFETY: separate live slices bound both buffers. Null requests system scratch.
        let written = unsafe {
            compression_decode_buffer(
                frame.as_mut_ptr(),
                frame.len(),
                packed.as_ptr(),
                packed.len(),
                std::ptr::null_mut(),
                COMPRESSION_LZ4,
            )
        };
        ensure!(written == frame.len());
    }
    Ok(())
}

struct Media {
    child: Child,
    input: tokio::process::ChildStdin,
    output: tokio::process::ChildStdout,
}

async fn read_frame(output: &mut tokio::process::ChildStdout, frame: &mut [u8]) -> Result<()> {
    #[cfg(target_os = "macos")]
    if frame.len() == 1920 * 1080 * 4 {
        return read_hd_block(output, frame).await;
    }
    output.read_exact(frame).await?;
    Ok(())
}

impl Media {
    async fn start(ip: Ipv4Addr, sending: bool, hd: bool) -> Result<Self> {
        let mut child = if hd {
            spawn("linko-window-hd", HD, true)?
        } else {
            spawn("linko-window-live", MEDIA, true)?
        };
        let mut input = child.stdin.take().context("missing control")?;
        let output = child.stdout.take().context("missing output")?;
        let role = if sending { 0x51575053 } else { 0x51575056 };
        input.write_u32_le(role).await?;
        input.write_u32_le(ip.into()).await?;
        input.flush().await?;
        Ok(Self {
            child,
            input,
            output,
        })
    }

    async fn describe(&mut self) -> Result<Vec<u8>> {
        let length = self.output.read_u32_le().await? as usize;
        ensure!((1..=32768).contains(&length));
        let mut data = vec![0; length];
        self.output.read_exact(&mut data).await?;
        Ok(data)
    }

    async fn apply(&mut self, data: &[u8]) -> Result<()> {
        ensure!((1..=32768).contains(&data.len()));
        self.input.write_u32_le(data.len() as u32).await?;
        self.input.write_all(data).await?;
        self.input.flush().await?;
        Ok(())
    }
}

pub(super) struct Session {
    pub identity: Identity,
    pub peer: PeerPin,
    pub target: SocketAddr,
    pub controls: mpsc::Receiver<Control>,
    pub state: watch::Sender<State>,
    pub frames: watch::Sender<Option<std::sync::Arc<Frame>>>,
    pub repaint: Option<eframe::egui::Context>,
}

impl Session {
    pub async fn run(self, sending: bool, retirement: &mut Option<Retirement>) -> Result<()> {
        self.run_profile(sending, retirement, HD.is_some()).await
    }

    async fn run_profile(
        mut self,
        sending: bool,
        retirement: &mut Option<Retirement>,
        support_hd: bool,
    ) -> Result<()> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.connect(self.target)?;
        let SocketAddr::V4(local) = socket.local_addr()? else {
            anyhow::bail!("IPv4 required");
        };
        let ip = *local.ip();
        drop(socket);
        let port = if sending { 0 } else { self.target.port() };
        let listener = Listener::bind_profiles(
            (ip, port).into(),
            &self.identity,
            self.peer,
            LIMIT,
            support_hd,
        )
        .await?;
        *retirement = Some(listener.retirement());
        if sending {
            let mut picker = spawn("linko-window-picker", PICKER, false)?;
            let mut selection = picker.stdin.take().context("missing picker")?;
            let mut capture = picker.stdout.take().context("missing capture")?;
            let names = timeout(Duration::from_secs(60), async {
                let count = capture.read_u8().await?;
                ensure!((1..=128).contains(&count));
                let mut items = Vec::new();
                for _ in 0..count {
                    let length = capture.read_u16_le().await? as usize;
                    ensure!((1..=1024).contains(&length));
                    let mut name = vec![0; length];
                    capture.read_exact(&mut name).await?;
                    items.push(String::from_utf8(name)?);
                }
                Ok::<_, anyhow::Error>(items)
            })
            .await??;
            let count = names.len();
            self.state.send_replace(State::Pick(names));
            let Some(Control::Select(index)) = self.controls.recv().await else {
                anyhow::bail!("selection cancelled");
            };
            ensure!((index as usize) < count);
            self.state.send_replace(State::Waiting);
            let prepared = listener.prepare(self.target).await?;
            let hd = prepared.hd();
            let mut media = Media::start(ip, true, hd).await?;
            let offer = timeout(START, media.describe()).await??;
            let (view, answer) = prepared.send(Window::fresh(), &offer).await?;
            timeout(START, media.apply(&answer)).await??;
            // The private picker lists at most 128 windows. Bit 7 selects its profile.
            selection.write_u8(index | (u8::from(hd) << 7)).await?;
            selection.flush().await?;
            self.state.send_replace(State::Sharing);
            let forward = async {
                let [width, height] = dimensions(hd);
                let mut frame = vec![0; width * height * 4];
                loop {
                    let length = if cfg!(target_os = "macos") && hd {
                        let n = capture.read_u32_le().await? as usize;
                        ensure!((1..=frame.len()).contains(&n));
                        n
                    } else {
                        frame.len()
                    };
                    capture.read_exact(&mut frame[..length]).await?;
                    if cfg!(target_os = "macos") && hd {
                        media.input.write_u32_le(length as u32).await?;
                    }
                    media.input.write_all(&frame[..length]).await?;
                }
            };
            tokio::select! {
                biased;
                _ = view.ended() => Ok(()),
                _ = picker.wait() => anyhow::bail!("window closed"),
                _ = media.child.wait() => anyhow::bail!("media ended"),
                result = forward => result,
            }
        } else {
            self.state.send_replace(State::Listening);
            let request = listener.incoming().await?;
            self.state.send_replace(State::Invited);
            tokio::select! {
                biased;
                _ = request.ended() => anyhow::bail!("invitation ended"),
                reply = self.controls.recv() => ensure!(matches!(reply, Some(Control::Accept))),
            }
            self.state.send_replace(State::Starting);
            let hd = request.hd();
            let [width, height] = dimensions(hd);
            let mut media = Media::start(ip, false, hd).await?;
            let decoder = &mut media;
            let view = request
                .accept(|offer| async move {
                    decoder.apply(&offer).await?;
                    Ok(decoder.describe().await?.into())
                })
                .await?;
            let mut wait = START;
            #[cfg(all(test, target_os = "macos"))]
            let mut counts = (Instant::now(), 0_u64);
            loop {
                let mut frame = vec![0; width * height * 4];
                tokio::select! {
                    biased;
                    _ = view.ended() => return Ok(()),
                    _ = media.child.wait() => anyhow::bail!("media ended"),
                    result = timeout(wait, read_frame(&mut media.output, &mut frame)) => {
                        result??;
                        self.frames.send_replace(Some(std::sync::Arc::new(Frame {
                            stamp: Instant::now(),
                            hd,
                            pixels: frame,
                        })));
                        if let Some(ctx) = &self.repaint {
                            ctx.request_repaint();
                        }
                        #[cfg(all(test, target_os = "macos"))]
                        if hd && self.repaint.is_some() {
                            counts.1 += 1;
                            if counts.0.elapsed() >= Duration::from_secs(1) {
                                use std::time::{SystemTime, UNIX_EPOCH};
                                let ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
                                eprintln!("Motion app ms={ms} delivered={}", counts.1);
                                counts.0 = Instant::now();
                            }
                        }
                        if wait == START {
                            self.state.send_replace(State::Watching);
                        }
                        wait = Duration::from_secs(2);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn local_blocks_are_bounded_and_must_be_complete() -> Result<()> {
        let mut frame = [0; 4];
        let invalid: [&[u8]; 4] = [
            &[0, 0, 0, 0],
            &[5, 0, 0, 0],
            &[4, 0, 0, 0, 1],
            &[1, 0, 0, 0, 0],
        ];
        for mut bytes in invalid {
            assert!(read_hd_block(&mut bytes, &mut frame).await.is_err());
        }
        let mut bytes = &[4, 0, 0, 0, 1, 2, 3, 4][..];
        read_hd_block(&mut bytes, &mut frame).await?;
        assert_eq!(frame, [1, 2, 3, 4]);
        Ok(())
    }

    #[tokio::test]
    async fn native_window_round_trip() -> Result<()> {
        if !available() {
            ensure!(verified("linko-window-picker", PICKER).is_err());
            return Ok(());
        }
        timeout(Duration::from_secs(45), async {
            for (source, viewer) in [(true, true), (false, true), (true, false)] {
                exercise(source, viewer).await?;
            }
            Ok(())
        })
        .await?
    }

    async fn exercise(tx: bool, rx: bool) -> Result<()> {
        let title = std::env::var("LINKO_OWNED_TEST_WINDOW")?;
        let sender = Identity::generate()?;
        let receiver = Identity::generate()?;
        let source_pin = sender.certificate.clone().into();
        let target_pin = receiver.certificate.clone().into();
        let port = 24879 + u16::from(tx) + 3 * u16::from(rx);
        let target = (Ipv4Addr::LOCALHOST, port).into();
        let (reply, controls) = mpsc::channel(1);
        let (state, mut status) = watch::channel(State::Starting);
        let (frames, mut pixels) = watch::channel(None);
        let viewer = Session {
            repaint: None,
            identity: receiver,
            peer: source_pin,
            target,
            controls,
            state,
            frames,
        };
        let watching = tokio::spawn(async move { viewer.run_profile(false, &mut None, rx).await });
        status.wait_for(|s| matches!(s, State::Listening)).await?;
        let (select, controls) = mpsc::channel(1);
        let (state, mut picker) = watch::channel(State::Starting);
        let source = Session {
            repaint: None,
            identity: sender,
            peer: target_pin,
            target,
            controls,
            state,
            frames: watch::channel(None).0,
        };
        let sharing = tokio::spawn(async move { source.run_profile(true, &mut None, tx).await });
        let index = {
            let list = picker.wait_for(|s| matches!(s, State::Pick(_))).await?;
            let State::Pick(names) = &*list else {
                anyhow::bail!("no selection");
            };
            names.iter().position(|n| n == &title).context("fixture")?
        };
        select.send(Control::Select(index as u8)).await?;
        status.wait_for(|s| matches!(s, State::Invited)).await?;
        ensure!(pixels.borrow().is_none());
        reply.send(Control::Accept).await?;
        let mut colors = 0;
        let mut count = 0;
        let mut started = Instant::now();
        while colors != 3 || (tx && rx && started.elapsed() < Duration::from_secs(3)) {
            pixels.changed().await?;
            if count == 0 {
                started = Instant::now();
            }
            count += 1;
            let latest = pixels.borrow_and_update();
            let sample = latest.as_ref().context("no pixels")?;
            ensure!(sample.hd == (tx && rx));
            let [width, height] = dimensions(sample.hd);
            let frame = &sample.pixels;
            ensure!(frame.len() == width * height * 4);
            let at = (height / 2 * width + width / 2) * 4;
            ensure!(frame[at + 3] == 255);
            if frame[at] > 150 && frame[at + 2] < 100 {
                colors |= 1;
            }
            if frame[at + 2] > 150 && frame[at] < 100 {
                colors |= 2;
            }
        }
        if tx && rx {
            let fps = f64::from(count - 1) / started.elapsed().as_secs_f64();
            println!("Native HD receive rate {fps:.2} fps");
        }
        sharing.abort();
        let _ = sharing.await;
        timeout(Duration::from_secs(6), watching).await???;
        ensure!(pixels.has_changed().is_err());
        println!("Native profiles tx={tx} rx={rx} passed");
        println!("Selected native window, approved video, both colors and remote stop passed.");
        Ok(())
    }
}
