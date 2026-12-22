//! One visible, explicitly approved window. Dropping a job invalidates all its channels.
mod session;

use super::{data_access, desktop_style, App, Page};
use anyhow::{Context, Result};
use eframe::egui;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch};

enum Control {
    Select(u8),
    Accept,
}

fn preview_image(size: [usize; 2], rgba: &[u8]) -> egui::ColorImage {
    // The worker already returns premultiplied RGBA. Color32 requires 4-byte
    // alignment, which a byte buffer does not guarantee.
    match bytemuck::try_cast_slice::<u8, egui::Color32>(rgba) {
        Ok(pixels) => egui::ColorImage::new(size, pixels.to_vec()),
        Err(_) => egui::ColorImage::from_rgba_premultiplied(size, rgba),
    }
}

enum State {
    Starting,
    Pick(Vec<String>),
    Waiting,
    Listening,
    Invited,
    Sharing,
    Watching,
}

struct Job {
    pin: data_access::Pin,
    controls: mpsc::Sender<Control>,
    state: watch::Receiver<State>,
    frames: watch::Receiver<Option<std::sync::Arc<session::Frame>>>,
    _cancel: oneshot::Sender<()>,
    result: oneshot::Receiver<bool>,
    started: Instant,
    observed_connection: bool,
}

#[derive(Default)]
pub(super) struct Panel {
    job: Option<Job>,
    image: Option<(Instant, egui::TextureHandle)>,
    #[cfg(all(test, target_os = "macos"))]
    stripe: Option<usize>,
    failed: bool,
}

impl Panel {
    pub(super) fn active(&self) -> bool {
        self.job.is_some()
    }

    pub(super) fn stop(&mut self) {
        *self = Self::default();
    }

    pub(super) fn preview(&self, ui: &egui::Ui, area: egui::Rect) -> bool {
        let Some((at, texture)) = &self.image else {
            return false;
        };
        if at.elapsed() >= Duration::from_secs(2) {
            return false;
        }
        let ratio = texture.aspect_ratio();
        let width = area.width().min(area.height() * ratio);
        let size = egui::vec2(width, width / ratio);
        let rect = egui::Rect::from_center_size(area.center(), size);
        ui.painter_at(area).image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        true
    }
}

impl App {
    fn begin_view(&mut self, sending: bool, ctx: &egui::Context) -> Result<()> {
        let target = data_access::default_target(self, 24879)
            .filter(|addr| match addr.ip() {
                std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
                _ => false,
            })
            .context("请先连接局域网设备")?;
        self.start_window_job(sending, target, ctx)
    }

    fn start_window_job(
        &mut self,
        sending: bool,
        target: std::net::SocketAddr,
        ctx: &egui::Context,
    ) -> Result<()> {
        anyhow::ensure!(session::available() && self.window_view.job.is_none());
        let (pin, identity, cert) = data_access::Pin::load(self)?;
        let (controls, commands) = mpsc::channel(1);
        let (state, status) = watch::channel(State::Starting);
        let (frames, pixels) = watch::channel(None);
        let (cancel, cancelled) = oneshot::channel();
        let (finish, result) = oneshot::channel();
        let session = session::Session {
            identity,
            peer: data_access::job_peer(self, cert),
            target,
            controls: commands,
            state,
            frames,
            repaint: Some(ctx.clone()),
        };
        std::thread::Builder::new()
            .name("window-view".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let mut retirement = None;
                let ok = runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = cancelled => true,
                        _ = tokio::time::sleep(Duration::from_secs(600)) => true,
                        result = session.run(sending, &mut retirement) => result.is_ok(),
                    }
                });
                let _ = finish.send(ok);
                if let Some(endpoint) = retirement {
                    runtime.block_on(endpoint.finish());
                }
            })?;
        self.window_view.failed = false;
        self.window_view.job = Some(Job {
            pin,
            controls,
            state: status,
            frames: pixels,
            _cancel: cancel,
            result,
            started: Instant::now(),
            observed_connection: self.connected,
        });
        Ok(())
    }

    pub(super) fn poll_window_view(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.window_view.job else {
            return;
        };
        if !job.pin.matches(self)
            || self.page != Page::Sharing
            || self.window_hidden
            || self.stopping.is_some()
            || (job.observed_connection && !self.connected)
            || job.started.elapsed() >= Duration::from_secs(600)
        {
            self.window_view.stop();
            return;
        }
        let panel = &mut self.window_view;
        let Some(job) = &mut panel.job else {
            return;
        };
        // Viewing can start independently while the input worker is still connecting.
        job.observed_connection |= self.connected;
        let interval = if panel.image.is_some() { 16 } else { 40 };
        ctx.request_repaint_after(Duration::from_millis(interval));
        match job.result.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => {}
            outcome => {
                panel.stop();
                panel.failed = !matches!(outcome, Ok(true));
                return;
            }
        }
        if job.frames.has_changed().unwrap_or(false) {
            // Release the watch guard before converting 1080p pixels. Otherwise
            // send_replace stalls the receiver's single-threaded runtime.
            let latest = job.frames.borrow_and_update().clone();
            if let Some(frame) = latest {
                #[cfg(all(test, target_os = "macos"))]
                if frame.hd && std::env::var_os("LINKO_MOTION_COUNTS").is_some() {
                    let row = &frame.pixels[540 * 1920 * 4..541 * 1920 * 4];
                    panel.stripe = row.as_chunks::<4>().0.iter().position(|p| p[1] > 180);
                }
                let image = preview_image(session::dimensions(frame.hd), &frame.pixels);
                let options = egui::TextureOptions::LINEAR;
                if let Some((stamp, texture)) = &mut panel.image {
                    texture.set(image, options);
                    *stamp = frame.stamp;
                } else {
                    let texture = ctx.load_texture("window-view", image, options);
                    panel.image = Some((frame.stamp, texture));
                }
            }
        }
        if panel
            .image
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() >= Duration::from_secs(2))
        {
            panel.stop();
            panel.failed = true;
        }
    }

    pub(super) fn window_controls(&mut self, ui: &mut egui::Ui) {
        let enabled = session::available() && data_access::ready(self);
        if let Some(job) = &self.window_view.job {
            let mut cancel = false;
            ui.horizontal_wrapped(|ui| {
                let state = job.state.borrow();
                match &*state {
                    State::Starting => {
                        ui.spinner();
                    }
                    State::Pick(names) => {
                        egui::ComboBox::from_id_salt("local-window")
                            .selected_text("选择窗口")
                            .show_ui(ui, |ui| {
                                for (i, name) in names.iter().enumerate() {
                                    if ui.button(name).clicked() {
                                        let _ = job.controls.try_send(Control::Select(i as u8));
                                    }
                                }
                            });
                    }
                    State::Invited => {
                        ui.label("另一台邀请你观看一个窗口 · 最多 10 分钟");
                        if ui.add(desktop_style::primary("接受")).clicked() {
                            let _ = job.controls.try_send(Control::Accept);
                        }
                    }
                    State::Listening => {
                        ui.label("等待另一台选择窗口");
                    }
                    State::Waiting => {
                        ui.label("等待另一台接受");
                    }
                    State::Watching | State::Sharing => {
                        let left = 600u64.saturating_sub(job.started.elapsed().as_secs());
                        let label = if matches!(*state, State::Sharing) {
                            "正在共享"
                        } else {
                            "仅观看"
                        };
                        ui.label(format!("{label} · {}:{:02}", left / 60, left % 60));
                    }
                }
                let action = match *state {
                    State::Sharing | State::Watching => "停止",
                    State::Invited => "拒绝",
                    _ => "取消",
                };
                cancel = ui.button(action).clicked();
            });
            if cancel {
                self.window_view.stop();
                ui.ctx().request_repaint();
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let select = ui
                .add_enabled(enabled, desktop_style::primary("选择窗口"))
                .clicked();
            let receive = ui
                .add_enabled(enabled, egui::Button::new("接收邀请"))
                .clicked();
            if select || receive {
                if self.begin_view(select, ui.ctx()).is_err() {
                    self.window_view.failed = true;
                }
                ui.ctx().request_repaint();
            }
        });
        if self.window_view.failed {
            ui.label("未能继续，请重试");
        } else if !session::available() {
            ui.label("未安装窗口组件");
        } else if !enabled {
            ui.label("请先配对并打开可写窗口");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Identity;

    #[test]
    fn preview_preserves_rgba_at_every_byte_alignment() {
        let mut bytes = [0; 11];
        for offset in 0..4 {
            let rgba = &mut bytes[offset..offset + 8];
            rgba.copy_from_slice(&[35, 7, 4, 128, 0, 64, 255, 255]);
            let reference = egui::ColorImage::from_rgba_premultiplied([2, 1], rgba);
            assert_eq!(preview_image([2, 1], rgba).pixels, reference.pixels);
        }
    }

    fn wait_for_panel(
        app: &mut App,
        ctx: &egui::Context,
        ready: impl Fn(&Panel) -> bool,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            app.poll_window_view(ctx);
            if ready(&app.window_view) {
                return Ok(());
            }
            anyhow::ensure!(app.window_view.active(), "window job ended early");
            anyhow::ensure!(Instant::now() < deadline, "window panel timeout");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(target_os = "macos")]
    fn measure_motion(viewer: &mut App, ctx: &egui::Context) -> Result<()> {
        use std::time::{SystemTime, UNIX_EPOCH};

        let start = Instant::now();
        let mut last = None;
        let mut drawn = 0;
        let mut next = 0;
        let mut changes = 0;
        let mut stripe = None;
        let (wake, events) = std::sync::mpsc::sync_channel(1);
        ctx.set_request_repaint_callback(move |request| {
            if request.delay.is_zero() {
                let _ = wake.try_send(());
            }
        });
        let mut poll = Duration::ZERO;
        let mut paint = Duration::ZERO;
        let mut ticks = 0;
        while start.elapsed() < Duration::from_secs(12) {
            let tick = Instant::now();
            viewer.poll_window_view(ctx);
            let prepared = Instant::now();
            poll += prepared.duration_since(tick);
            let panel = &viewer.window_view;
            let (stamp, texture) = panel.image.as_ref().context("lost preview")?;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let size = egui::vec2(ui.available_width().min(640.0), 480.0);
                let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                assert!(panel.preview(ui, area));
            });
            let shapes = std::mem::take(&mut output.shapes);
            let meshes = ctx.tessellate(shapes, output.pixels_per_point);
            // This headless backend consumes meshes but has no GPU texture store.
            output.drop_without_applying_deltas();
            paint += prepared.elapsed();
            ticks += 1;
            let visible = meshes.iter().any(|item| match &item.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh.texture_id == texture.id(),
                _ => false,
            });
            if visible && last != Some(*stamp) {
                drawn += 1;
                last = Some(*stamp);
                if panel.stripe.is_some() && panel.stripe != stripe {
                    changes += 1;
                }
                stripe = panel.stripe;
            }
            if start.elapsed().as_secs() >= next {
                let ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
                let pollms = poll.as_millis();
                let paintms = paint.as_millis();
                eprintln!(
                    "Motion display ms={ms} drawn={drawn} changes={changes} ticks={ticks} pollms={pollms} paintms={paintms}"
                );
                next += 1;
            }
            let _ = events.recv_timeout(Duration::from_millis(16).saturating_sub(tick.elapsed()));
        }
        anyhow::ensure!(changes > 1, "moving stripe not observed");
        Ok(())
    }

    #[test]
    fn native_window_round_trip_receiver_stop() -> Result<()> {
        if !session::available() {
            return Ok(());
        }
        let title = std::env::var("LINKO_OWNED_TEST_WINDOW")?;
        let left = crate::tests::Fixture::new()?;
        let right = crate::tests::Fixture::new()?;
        let mut source = App::load(left.path.clone());
        let mut viewer = App::load(right.path.clone());
        let a = Identity::create(&source.identity_dir())?;
        let b = Identity::create(&viewer.identity_dir())?;
        for (app, peer) in [(&mut source, &b), (&mut viewer, &a)] {
            std::fs::write(app.dir.join("trusted-peer.crt.der"), &peer.certificate)?;
            app.config.fingerprint = Some(peer.fingerprint());
            app.page = Page::Sharing;
        }
        let ctx = egui::Context::default();
        #[cfg(target_os = "macos")]
        eprintln!("Motion begin");
        let target = "127.0.0.1:24880".parse()?;
        viewer.start_window_job(false, target, &ctx)?;
        wait_for_panel(&mut viewer, &ctx, |panel| {
            panel
                .job
                .as_ref()
                .is_some_and(|job| matches!(*job.state.borrow(), State::Listening))
        })?;
        source.start_window_job(true, target, &ctx)?;
        wait_for_panel(&mut source, &ctx, |panel| {
            panel
                .job
                .as_ref()
                .is_some_and(|job| matches!(*job.state.borrow(), State::Pick(_)))
        })?;
        {
            let job = source.window_view.job.as_ref().context("missing picker")?;
            let state = job.state.borrow();
            let State::Pick(names) = &*state else {
                anyhow::bail!("picker disappeared");
            };
            let index = names.iter().position(|n| n == &title).context("fixture")?;
            anyhow::ensure!(job.controls.try_send(Control::Select(index as u8)).is_ok());
        }
        wait_for_panel(&mut viewer, &ctx, |panel| {
            panel
                .job
                .as_ref()
                .is_some_and(|job| matches!(*job.state.borrow(), State::Invited))
        })?;
        assert!(viewer.window_view.image.is_none());
        let job = viewer.window_view.job.as_ref().context("missing invite")?;
        anyhow::ensure!(job.controls.try_send(Control::Accept).is_ok());
        wait_for_panel(&mut viewer, &ctx, |panel| panel.image.is_some())?;
        let texture = &viewer.window_view.image.as_ref().unwrap().1;
        assert_eq!(texture.size(), [1920, 1080]);
        #[cfg(target_os = "macos")]
        if std::env::var_os("LINKO_MOTION_COUNTS").is_some() {
            measure_motion(&mut viewer, &ctx)?;
        }
        assert!(source.window_view.active());
        let stopped = Instant::now();
        viewer.window_view.stop();
        assert!(!viewer.window_view.active() && viewer.window_view.image.is_none());
        wait_for_panel(&mut source, &ctx, |panel| !panel.active())?;
        assert!(stopped.elapsed() < Duration::from_secs(2));
        assert!(!source.window_view.failed);
        drop(viewer);
        drop(source);
        left.close()?;
        right.close()?;
        println!("App receiver cleared live texture and source retired.");
        Ok(())
    }

    #[test]
    fn terminal_paths_drop_the_texture_and_reject_late_frames() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        Identity::create(&app.identity_dir())?;
        let peer = Identity::generate()?;
        std::fs::write(app.dir.join("trusted-peer.crt.der"), &peer.certificate)?;
        app.config.fingerprint = Some(peer.fingerprint());
        let ctx = egui::Context::default();
        for mode in 0..7 {
            app.page = Page::Sharing;
            app.connected = mode == 4;
            let (pin, _, _) = data_access::Pin::load(&app)?;
            let (controls, _commands) = mpsc::channel(1);
            let (_state, state) = watch::channel(State::Watching);
            let (pixels, frames) = watch::channel(None);
            let (cancel, mut cancelled) = oneshot::channel();
            let (finish, result) = oneshot::channel();
            app.window_view.job = Some(Job {
                pin,
                controls,
                state,
                frames,
                _cancel: cancel,
                result,
                started: Instant::now(),
                observed_connection: app.connected,
            });
            let [width, height] = session::dimensions(mode == 5);
            let frame = |value| {
                std::sync::Arc::new(session::Frame {
                    stamp: Instant::now(),
                    hd: mode == 5,
                    pixels: vec![value; width * height * 4],
                })
            };
            pixels.send_replace(Some(frame(255)));
            app.poll_window_view(&ctx);
            assert!(app.window_view.image.is_some());
            match mode {
                0 => app.window_view.stop(),
                1 => finish.send(false).unwrap(),
                2 => app.page = Page::Displays,
                3 => app.window_view.job.as_mut().unwrap().started -= Duration::from_secs(601),
                4 => app.connected = false,
                5 => {
                    app.connected = true;
                    app.poll_window_view(&ctx);
                    assert!(app.window_view.image.is_some());
                    app.connected = false;
                    pixels.send_replace(Some(frame(0)));
                }
                _ => app.stop(),
            }
            app.poll_window_view(&ctx);
            assert!(app.window_view.image.is_none() && !app.window_view.active());
            assert!(pixels.is_closed());
            assert_eq!(
                cancelled.try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            );
        }
        drop(app);
        fixture.close()
    }
}
