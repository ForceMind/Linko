//! Copy a verified local receive result through an explicit gesture in Linko.
use super::{
    data_access::Pin,
    egui,
    file_drop_reservation::{Reservation, Status},
    transport::{
        file_drop_link,
        file_transfer::{drop_admission, PreparedDropPath, ReceivedFile},
    },
    App, Page, SessionMode,
};
use anyhow::{ensure, Context, Result};
use drop_admission::{Admission, Content, Effect, NativeOutcome, Ticket};
use peerglide_platform::{display_layout::Layout, now_ms, read_display_layout};
use peerglide_protocol::file_drop_ipc::EntryPoint;
use std::{
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const PREPARED_FOR: Duration = Duration::from_secs(60);
const LAYOUT_POLL: Duration = Duration::from_millis(500);

struct Source {
    direct: Option<super::file_drop_reservation::Link>,
    pin: Pin,
    file: Arc<ReceivedFile>,
    bind: Option<SocketAddr>,
}

struct Scope {
    context: drop_admission::Context,
    layout: Layout,
}

impl Scope {
    fn verify_layout(&self) -> Result<()> {
        let current = read_display_layout().context("无法重新读取本机显示器")?;
        self.verify_snapshot(&current)
    }

    fn verify_snapshot(&self, current: &Layout) -> Result<()> {
        ensure!(self.layout.same_configuration(current), "显示器布局已变化");
        Ok(())
    }
}

struct Preparation {
    _cancel: CancelPreparation,
    scope: Scope,
    result: mpsc::Receiver<Result<PreparedDropPath>>,
}

struct CancelPreparation(Arc<AtomicBool>);

impl Drop for CancelPreparation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct Prepared {
    path: PreparedDropPath,
    attempt: Attempt,
}

struct Attempt {
    scope: Scope,
    ticket: Ticket,
    expires: Instant,
    next_layout_check: Instant,
}

#[derive(Default)]
pub(super) struct HandoffRegion {
    pub(super) entry: Option<EntryPoint>,
    rect: Option<egui::Rect>,
    pressed: bool,
    #[cfg(target_os = "macos")]
    pub(super) press: Option<peerglide_platform::macos_native_drop::HandoffPress>,
}

impl HandoffRegion {
    pub(super) fn ui(
        &mut self,
        app: &App,
        ui: &mut egui::Ui,
        layout: &Layout,
        reservation: &Reservation,
        label: &str,
    ) -> Result<bool> {
        self.ui_state(
            app,
            ui,
            layout,
            reservation.target_position_frozen(),
            reservation.target_down(),
            label,
        )
    }

    pub(super) fn ui_state(
        &mut self,
        app: &App,
        ui: &mut egui::Ui,
        layout: &Layout,
        frozen: bool,
        target_down: bool,
        label: &str,
    ) -> Result<bool> {
        let region = ui.add(egui::Label::new(label).sense(egui::Sense::hover()));
        let rect = region.rect;
        let fully_visible = ui.clip_rect().contains_rect(rect);
        let position = ui.input(|input| input.viewport().inner_rect.map(|rect| rect.min));
        let global = position.map(|origin| origin + rect.center().to_vec2());
        let display = app.display_inventory.drop_display(layout)?;
        let entry = global.filter(|_| fully_visible).and_then(|point| {
            let scale = if cfg!(windows) {
                ui.ctx().pixels_per_point()
            } else {
                ui.ctx().zoom_factor()
            };
            let bounds = display.bounds;
            EntryPoint::new(
                (f64::from(point.x * scale) - bounds.left) / (bounds.right - bounds.left - 1.0),
                (f64::from(point.y * scale) - bounds.top) / (bounds.bottom - bounds.top - 1.0),
            )
        });
        if entry.is_none() {
            ui.label("请将拖放起点完整显示在接收屏幕上。");
        }
        if self.entry != entry || self.rect != Some(rect) {
            ensure!(!frozen, "拖放起点已移动");
            self.entry = entry;
            self.rect = Some(rect);
            self.pressed = false;
        }
        if region.hovered() && super::file_drop_reservation::owns_press(&region) {
            #[cfg(target_os = "macos")]
            {
                self.press = peerglide_platform::macos_native_drop::HandoffPress::current();
                self.pressed = self.press.is_some();
            }
            #[cfg(all(windows, target_env = "msvc"))]
            {
                self.pressed = true;
            }
        }
        if !ui.input(|input| input.pointer.primary_down()) {
            self.pressed = false;
            #[cfg(target_os = "macos")]
            {
                self.press = None;
            }
        }
        if target_down && self.pressed && entry.is_some() {
            let local_cursor = peerglide_platform::cursor_position()
                .and_then(|point| {
                    super::cursor_overlay::points(
                        point,
                        cfg!(windows),
                        ui.ctx().pixels_per_point(),
                        ui.ctx().zoom_factor(),
                    )
                })
                .zip(position)
                .map(|(point, origin)| point - origin.to_vec2());
            ensure!(
                local_cursor.is_some_and(|point| rect.contains(point)),
                "鼠标没有落在本机接棒区域"
            );
            return Ok(true);
        }
        Ok(false)
    }
}

struct Handoff {
    file: Option<PreparedDropPath>,
    region: HandoffRegion,
    #[cfg(target_os = "macos")]
    drag: Option<peerglide_platform::macos_native_drop::Drag>,
    #[cfg(target_os = "macos")]
    delivery: Arc<std::sync::atomic::AtomicU8>,
    attempt: Attempt,
    reservation: Reservation,
    edge: String,
}

impl Attempt {
    fn current(&mut self, now: Instant) -> bool {
        if now >= self.expires {
            return false;
        }
        if now < self.next_layout_check {
            return true;
        }
        self.next_layout_check = now + LAYOUT_POLL;
        self.scope.verify_layout().is_ok()
    }
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Preparing(Preparation),
    Ready(Prepared),
    Handoff(Box<Handoff>),
    #[cfg(target_os = "macos")]
    Dragging {
        drag: peerglide_platform::macos_native_drop::Drag,
        attempt: Attempt,
        _path: Option<PreparedDropPath>,
    },
}

#[derive(Default)]
pub(super) struct Export {
    source: Option<Source>,
    state: State,
    admission: Admission,
    gesture: u64,
    unknown: Option<Ticket>,
    notice: Option<&'static str>,
}

pub(super) fn eligible(app: &App) -> bool {
    super::data_access::ready(app)
        && !app.window_hidden
        && !app.recovery_blocked
        && (app.child.is_none()
            || matches!(
                app.active_mode,
                Some(SessionMode::Communication | SessionMode::Probe)
            ))
        && app.pending_start != Some(SessionMode::Native)
}

fn can_prepare_handoff(app: &App) -> bool {
    eligible(app) && app.page == Page::Transfers && app.child.is_none() && app.config.allow
}

impl Export {
    fn direct_copy(&self, app: &App) -> bool {
        app.page == Page::Transfers
            && app.config.allow
            && self.source.as_ref().is_some_and(|source| {
                source.bind.is_some()
                    && source.pin.matches(app)
                    && source.direct.as_ref().is_some_and(|link| link.local(app))
            })
    }

    pub(super) fn active(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    pub(super) fn received(
        &mut self,
        app: &mut App,
        pin: Pin,
        file: ReceivedFile,
        bind: Option<SocketAddr>,
        direct: Option<super::file_drop_reservation::Link>,
    ) {
        self.stop(app);
        self.notice = None;
        self.source = pin.authenticates(file.drop_origin()).then(|| Source {
            direct,
            pin,
            file: Arc::new(file),
            bind,
        });
    }

    pub(super) fn handoff_active(&self) -> bool {
        matches!(self.state, State::Handoff(_))
    }

    pub(super) fn stop(&mut self, app: &mut App) {
        let ticket = match std::mem::take(&mut self.state) {
            State::Idle => return,
            State::Preparing(_) => None,
            State::Ready(prepared) => Some(prepared.attempt.ticket),
            State::Handoff(handoff) => {
                #[cfg(target_os = "macos")]
                {
                    handoff.delivery.store(2, Ordering::Release);
                    if let Some(drag) = &handoff.drag {
                        drag.request_cancel();
                    }
                }
                handoff.reservation.cancel(app);
                Some(handoff.attempt.ticket)
            }
            #[cfg(target_os = "macos")]
            State::Dragging { attempt, .. } => Some(attempt.ticket),
        };
        self.notice = Some(if ticket.is_some_and(|ticket| self.cancel(ticket)) {
            "拖放已停止。如已放下文件，请检查目标应用。"
        } else {
            "本次复制准备已取消，接收文件仍在原目录。"
        });
    }

    fn cancel(&mut self, ticket: Ticket) -> bool {
        let unknown = self.admission.cancel(ticket) == Ok(drop_admission::State::Unknown);
        if unknown {
            self.unknown = Some(ticket);
        }
        unknown
    }

    pub(super) fn tick(&mut self, app: &mut App, ctx: &egui::Context) {
        if self
            .source
            .as_ref()
            .is_some_and(|source| !source.pin.matches(app))
        {
            self.stop(app);
            self.source = None;
        }
        if self.handoff_active() {
            if self.tick_handoff(app, ctx).is_err() {
                self.stop(app);
                self.notice = Some("本次接棒预约已结束，请重新准备。");
            }
            return;
        }
        if !(eligible(app) || self.direct_copy(app)) || app.page != Page::Transfers {
            self.stop(app);
            return;
        }
        if matches!(self.state, State::Preparing(_) | State::Ready(_))
            && !ctx.input(|input| input.focused)
        {
            self.stop(app);
            return;
        }
        self.state = match std::mem::take(&mut self.state) {
            State::Idle => State::Idle,
            State::Handoff(_) => unreachable!("handoff already polled"),
            State::Ready(mut prepared) => {
                if prepared.attempt.current(Instant::now()) {
                    State::Ready(prepared)
                } else {
                    self.cancel(prepared.attempt.ticket);
                    self.notice = Some("布局已变化或复制准备已过期，请重新校验。");
                    State::Idle
                }
            }
            State::Preparing(preparation) => match preparation.result.try_recv() {
                Ok(Ok(path)) => match self.prepare_ticket(preparation.scope) {
                    Ok(attempt) => {
                        self.notice = None;
                        State::Ready(Prepared { path, attempt })
                    }
                    Err(_) => {
                        self.notice = Some("当前布局或本次拖放已失效，请重新准备。");
                        State::Idle
                    }
                },
                Err(mpsc::TryRecvError::Empty) => State::Preparing(preparation),
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.notice = Some("文件无法完成重新校验，请检查接收目录。");
                    State::Idle
                }
            },
            #[cfg(target_os = "macos")]
            State::Dragging {
                drag,
                mut attempt,
                _path,
            } => {
                if let Some(outcome) = drag.outcome() {
                    use peerglide_platform::macos_native_drop::Outcome;
                    let outcome = match outcome {
                        Outcome::Copied => NativeOutcome::Copied,
                        Outcome::Cancelled => NativeOutcome::Cancelled,
                        Outcome::Unknown => NativeOutcome::Unknown,
                    };
                    self.complete(app, &attempt, outcome);
                    State::Idle
                } else if !attempt.current(Instant::now()) {
                    drag.request_cancel();
                    self.cancel(attempt.ticket);
                    self.notice = Some("拖放已失效，请检查目标应用。");
                    State::Idle
                } else {
                    State::Dragging {
                        drag,
                        attempt,
                        _path,
                    }
                }
            }
        };
    }

    fn tick_handoff(&mut self, app: &mut App, ctx: &egui::Context) -> Result<()> {
        let State::Handoff(handoff) = &mut self.state else {
            return Ok(());
        };
        ensure!(
            super::data_access::ready(app)
                && app.page == Page::Transfers
                && app.config.allow
                && !app.recovery_blocked
                && !app.window_hidden
                && app.stopping.is_none()
                && (app.child.is_none() || !app.input_terminal)
                && app.displayed_edge() == handoff.edge.as_str()
                && ctx.input(|input| (input.focused || handoff.file.is_none())
                    && !input.viewport().close_requested()
                    && !input.viewport().minimized.unwrap_or(false)),
            "文件接棒本机许可已失效"
        );
        let now = Instant::now();
        ensure!(handoff.attempt.current(now), "接棒布局或时限已变化");
        let source = self.source.as_ref().context("没有已接收文件")?;
        handoff.reservation.tick(app, &source.pin, now)?;
        if let Some(lease) = handoff.reservation.pending_lease() {
            let Some(entry) = handoff.region.entry else {
                return Ok(());
            };
            handoff.attempt.scope.verify_layout()?;
            self.admission
                .file_ready(
                    handoff.attempt.ticket,
                    handoff.attempt.scope.context,
                    source.file.drop_origin().transfer(),
                    now_ms(),
                    true,
                )
                .map_err(admission_error)?;
            handoff
                .reservation
                .confirm_ready(app, &source.pin, lease, entry, now)?;
        }
        #[cfg(target_os = "macos")]
        {
            if handoff.reservation.target_down()
                && handoff.drag.as_ref().is_some_and(|drag| drag.started())
            {
                handoff.reservation.target_started(app)?;
            }
            if handoff.reservation.target_drop() {
                handoff.attempt.scope.verify_layout()?;
                source.pin.recheck(app)?;
                handoff.reservation.target_drop_ready(app)?;
            }
            if handoff.reservation.target_released()
                && handoff.delivery.load(Ordering::Acquire) == 0
            {
                handoff.attempt.scope.verify_layout()?;
                source.pin.recheck(app)?;
                handoff.delivery.store(1, Ordering::Release);
            }
            if let Some(outcome) = handoff.drag.as_ref().and_then(|drag| drag.outcome()) {
                use peerglide_platform::macos_native_drop::Outcome;
                let outcome = match outcome {
                    Outcome::Copied if handoff.reservation.target_released() => {
                        NativeOutcome::Copied
                    }
                    Outcome::Copied | Outcome::Unknown => NativeOutcome::Unknown,
                    Outcome::Cancelled => NativeOutcome::Cancelled,
                };
                let State::Handoff(handoff) = std::mem::take(&mut self.state) else {
                    unreachable!("handoff outcome needs its ticket");
                };
                handoff.reservation.cancel(app);
                self.complete_handoff(app, &handoff.attempt, outcome);
            }
        }
        Ok(())
    }

    fn prepare_handoff(&mut self, app: &mut App) -> Result<()> {
        ensure!(
            can_prepare_handoff(app) || self.direct_copy(app),
            "须由本机先批准文件接棒"
        );
        let source = self.source.as_ref().context("没有已接收文件")?;
        source.pin.recheck(app)?;
        let bind = source.bind.context("没有已确认的本机文件接收地址")?;
        let State::Ready(prepared) = std::mem::take(&mut self.state) else {
            return Ok(());
        };
        let Prepared { path, attempt } = prepared;
        let ticket = attempt.ticket;
        let result = (|| -> Result<Handoff> {
            attempt.scope.verify_layout()?;
            let request = super::file_drop_reservation::next_request(app)?;
            let slot = file_drop_link::Slot::arm(
                path,
                &mut self.admission,
                ticket,
                attempt.scope.context,
                now_ms(),
                true,
            )?;
            let (claim, proof, lifetime_ms) = slot.into_worker()?;
            let expires = attempt
                .expires
                .min(Instant::now() + Duration::from_millis(u64::from(lifetime_ms)));
            Ok(Handoff {
                file: Some(claim.file),
                region: HandoffRegion::default(),
                #[cfg(target_os = "macos")]
                drag: None,
                #[cfg(target_os = "macos")]
                delivery: Arc::new(std::sync::atomic::AtomicU8::new(0)),
                attempt,
                reservation: Reservation::new(proof, request, bind, expires),
                edge: app.displayed_edge().to_owned(),
            })
        })();
        match result {
            Ok(handoff) => {
                self.state = State::Handoff(Box::new(handoff));
                self.notice = None;
                Ok(())
            }
            Err(error) => {
                self.cancel(ticket);
                Err(error)
            }
        }
    }

    fn prepare(&mut self, app: &App) -> Result<()> {
        let source = self.source.as_ref().context("没有已接收文件")?;
        source.pin.recheck(app)?;
        ensure!(
            (eligible(app) || self.direct_copy(app)) && app.page == Page::Transfers,
            "当前状态无法开始本机复制拖放"
        );
        let file = source.file.clone();
        let layout = read_display_layout().context("无法读取本机显示器")?;
        self.gesture = self.gesture.checked_add(1).context("拖放次数已达上限")?;
        let scope = Scope {
            context: drop_admission::Context {
                connection: file.drop_origin().connection(),
                layout_epoch: layout.local_epoch(),
                gesture_generation: self.gesture,
                focused: true,
            },
            layout,
        };
        if let Some(ticket) = self.unknown.take() {
            self.admission
                .acknowledge_unknown(ticket)
                .map_err(admission_error)?;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_stop = cancelled.clone();
        let wake = app.wake_ui.clone();
        let (result, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("linko-prepare-copy-drop".into())
            .spawn(move || {
                let prepared = file.prepare_drop(|| {
                    if worker_stop.load(Ordering::Acquire) {
                        Err(io::ErrorKind::Interrupted.into())
                    } else {
                        Ok(())
                    }
                });
                let _ = result.send(prepared);
                wake();
            })?;
        self.state = State::Preparing(Preparation {
            _cancel: CancelPreparation(cancelled),
            scope,
            result: receive,
        });
        self.notice = None;
        Ok(())
    }

    fn prepare_ticket(&mut self, scope: Scope) -> Result<Attempt> {
        scope.verify_layout()?;
        let source = self.source.as_ref().context("没有已接收文件")?;
        let origin = source.file.drop_origin();
        ensure!(
            scope.context.connection == origin.connection(),
            "接收连接已变化"
        );
        let now = now_ms();
        let ticket = self
            .admission
            .begin(scope.context, origin.transfer(), Content::File, now, true)
            .map_err(admission_error)?;
        self.admission
            .verified(ticket, scope.context, now, true)
            .map_err(admission_error)?;
        let now = Instant::now();
        Ok(Attempt {
            scope,
            ticket,
            expires: now + PREPARED_FOR,
            next_layout_check: now + LAYOUT_POLL,
        })
    }

    fn start_drag(&mut self, app: &App, copy: bool) {
        let State::Ready(prepared) = std::mem::take(&mut self.state) else {
            return;
        };
        let ticket = prepared.attempt.ticket;
        if self.submit(app, prepared, copy).is_err() {
            self.notice = Some(if self.cancel(ticket) {
                "拖放结果未确认，请检查目标应用。"
            } else {
                "复制准备已失效，请重新校验后拖放。"
            });
        }
    }

    fn submit(&mut self, app: &App, prepared: Prepared, copy: bool) -> Result<()> {
        let Prepared { path, attempt } = prepared;
        let source = self.source.as_ref().context("没有已接收文件")?;
        source.pin.recheck(app)?;
        attempt.scope.verify_layout()?;
        let remaining = attempt.expires.saturating_duration_since(Instant::now());
        ensure!(
            !remaining.is_zero() && eligible(app) && app.page == Page::Transfers,
            "请重新准备复制拖放"
        );
        self.admission
            .submit(
                attempt.ticket,
                attempt.scope.context,
                now_ms(),
                true,
                Effect::Copy,
            )
            .map_err(admission_error)?;
        #[cfg(all(windows, target_env = "msvc"))]
        {
            use peerglide_platform::windows_native_drop::{
                drag_prepared_file, drag_verified_file, Outcome,
            };
            let result = if copy {
                let mut reader = path.into_verified_reader();
                drag_verified_file(
                    source.file.name(),
                    reader.size(),
                    remaining,
                    move |offset, output| reader.read_at(offset, output),
                )?
            } else {
                drag_prepared_file(path.path(), remaining)?
            };
            let outcome = match result {
                Outcome::Copied => NativeOutcome::Copied,
                Outcome::Cancelled => NativeOutcome::Cancelled,
                Outcome::Unknown => NativeOutcome::Unknown,
            };
            self.complete(app, &attempt, outcome);
        }
        #[cfg(target_os = "macos")]
        {
            use peerglide_platform::macos_native_drop::Drag;
            let (drag, retained) = if copy {
                let write = move |destination: &std::path::Path, allowed: &dyn Fn() -> bool| {
                    path.copy_to_drop_destination(destination, || {
                        if allowed() {
                            Ok(())
                        } else {
                            Err(io::ErrorKind::Interrupted.into())
                        }
                    })
                };
                let drag = Drag::start_file_promise(source.file.name(), remaining, write)?;
                (drag, None)
            } else {
                let drag = Drag::start_prepared_file(path.path(), remaining)?;
                (drag, Some(path))
            };
            self.state = State::Dragging {
                drag,
                attempt,
                _path: retained,
            };
        }
        Ok(())
    }

    fn complete(&mut self, app: &App, attempt: &Attempt, outcome: NativeOutcome) {
        let current = eligible(app)
            && app.page == Page::Transfers
            && self.source.as_ref().is_some_and(|source| {
                source.file.drop_origin().connection() == attempt.scope.context.connection
                    && source.pin.recheck(app).is_ok()
            })
            && attempt.scope.verify_layout().is_ok();
        self.report_outcome(attempt, current, outcome);
    }

    fn complete_handoff(&mut self, app: &App, attempt: &Attempt, outcome: NativeOutcome) {
        let current = super::data_access::ready(app)
            && app.page == Page::Transfers
            && app.config.allow
            && self
                .source
                .as_ref()
                .is_some_and(|source| source.pin.recheck(app).is_ok())
            && attempt.scope.verify_layout().is_ok();
        self.report_outcome(attempt, current, outcome);
    }

    fn report_outcome(&mut self, attempt: &Attempt, current: bool, outcome: NativeOutcome) {
        let reported = self.admission.complete(
            attempt.ticket,
            attempt.scope.context,
            now_ms(),
            current,
            outcome,
        );
        let outcome = if reported.is_err() {
            self.cancel(attempt.ticket);
            NativeOutcome::Unknown
        } else {
            if outcome == NativeOutcome::Unknown {
                self.unknown = Some(attempt.ticket);
            }
            outcome
        };
        self.notice = Some(match outcome {
            NativeOutcome::Copied => "系统报告复制拖放已完成。",
            NativeOutcome::Cancelled => "系统报告拖放已取消。",
            NativeOutcome::Unknown => "拖放结果未确认，请检查目标应用。",
        });
    }

    fn handoff_area(&mut self, app: &mut App, ui: &mut egui::Ui) -> Result<()> {
        let State::Handoff(handoff) = &mut self.state else {
            return Ok(());
        };
        if handoff.file.is_none() {
            ui.label("正在接收跨机拖动。");
            return Ok(());
        }
        if handoff.region.ui(
            app,
            ui,
            &handoff.attempt.scope.layout,
            &handoff.reservation,
            "跨机文件拖放起点",
        )? {
            self.begin_handoff_drag(app)?;
        }
        Ok(())
    }

    fn begin_handoff_drag(&mut self, app: &mut App) -> Result<()> {
        let State::Handoff(mut handoff) = std::mem::take(&mut self.state) else {
            anyhow::bail!("没有本机拖放批准");
        };
        let source = self.source.as_ref().context("没有已接收文件")?;
        let pin = source.pin.clone();
        let file = source.file.clone();
        let ticket = handoff.attempt.ticket;
        let result = (|| -> Result<()> {
            pin.recheck(app)?;
            handoff.attempt.scope.verify_layout()?;
            let path = handoff.file.take().context("文件接棒已启动")?;
            let remaining = handoff
                .attempt
                .expires
                .saturating_duration_since(Instant::now());
            self.admission
                .submit(
                    ticket,
                    handoff.attempt.scope.context,
                    now_ms(),
                    true,
                    Effect::Copy,
                )
                .map_err(admission_error)?;
            #[cfg(target_os = "macos")]
            {
                use peerglide_platform::macos_native_drop::Drag;
                let press = handoff
                    .region
                    .press
                    .take()
                    .context("接收窗口没有收到对应的鼠标按下")?;
                let guard = handoff.reservation.delivery_guard()?;
                let delivery = handoff.delivery.clone();
                let write = move |destination: &std::path::Path, allowed: &dyn Fn() -> bool| {
                    let deadline = Instant::now() + Duration::from_millis(350);
                    while allowed()
                        && guard.valid()
                        && delivery.load(Ordering::Acquire) == 0
                        && Instant::now() < deadline
                    {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    path.copy_to_drop_destination(destination, || {
                        if allowed() && guard.valid() && delivery.load(Ordering::Acquire) == 1 {
                            Ok(())
                        } else {
                            Err(io::ErrorKind::Interrupted.into())
                        }
                    })
                };
                handoff.drag = Some(Drag::start_handoff_promise(
                    file.name(),
                    remaining,
                    press,
                    write,
                )?);
            }
            #[cfg(all(windows, target_env = "msvc"))]
            {
                use peerglide_platform::windows_native_drop::{drag_handoff_file, Outcome};
                let guard = handoff.reservation.delivery_guard()?;
                let control = super::file_drop_reservation::NativeDelivery::open(
                    &handoff.reservation,
                    app,
                    &handoff.attempt.scope.layout,
                )?;
                let mut reader = path.into_verified_reader();
                let result = drag_handoff_file(
                    file.name(),
                    reader.size(),
                    remaining,
                    move |offset, output| {
                        ensure!(guard.valid(), "文件接棒已失效");
                        reader.read_at(offset, output)?;
                        ensure!(guard.valid(), "文件接棒已失效");
                        Ok(())
                    },
                    &|phase| control.native_check(phase),
                );
                control.finish(app);
                let outcome = match result? {
                    Outcome::Copied => NativeOutcome::Copied,
                    Outcome::Cancelled => NativeOutcome::Cancelled,
                    Outcome::Unknown => NativeOutcome::Unknown,
                };
                self.complete_handoff(app, &handoff.attempt, outcome);
            }
            Ok(())
        })();
        #[cfg(target_os = "macos")]
        if result.is_ok() {
            self.state = State::Handoff(handoff);
            return result;
        }
        handoff.reservation.cancel(app);
        if result.is_err() {
            #[cfg(target_os = "macos")]
            if let Some(drag) = &handoff.drag {
                handoff.delivery.store(2, Ordering::Release);
                drag.request_cancel();
            }
            self.notice = Some(if self.cancel(ticket) {
                "拖放结果未确认，请检查目标应用。"
            } else {
                "本次跨机拖放已取消。"
            });
        }
        result
    }

    pub(super) fn ui(&mut self, app: &mut App, ui: &mut egui::Ui) {
        let Some(source) = &self.source else {
            return;
        };
        ui.separator();
        ui.label(format!("已接收 {}", source.file.name()));
        if let State::Handoff(handoff) = &self.state {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 56.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| match handoff.reservation.status() {
                    Status::WaitingForWorker => {
                        ui.label("在本机开启键鼠协同后，将登记本次文件接棒。");
                        if ui
                            .add_enabled(
                                app.native_start_available(),
                                egui::Button::new("开启键鼠协同"),
                            )
                            .clicked()
                        {
                            app.workspace_action(super::desktop_state::Action::StartInput);
                        }
                    }
                    Status::Confirming => {
                        ui.label("正在等待工作进程确认文件接棒。");
                    }
                    Status::Listening(port) => {
                        ui.label(format!("本机 UDP {port} 已预约，等待已配对电脑。"));
                    }
                    Status::Matched => {
                        ui.label("文件预约已确认当前输入租约。");
                    }
                    Status::Press
                    | Status::SourceArmed
                    | Status::SourceCommitted
                    | Status::SourceReleased => {
                        unreachable!("source reservation in the receive panel");
                    }
                },
            );
            let cancelled = ui.button("撤回文件预约").clicked();
            if cancelled || self.handoff_area(app, ui).is_err() {
                self.stop(app);
            }
            return;
        }
        let direct = self.direct_copy(app);
        if !eligible(app) && !direct {
            ui.label("停止键鼠会话后可以将已接收文件拖出复制。");
            return;
        }
        match &self.state {
            State::Idle => {
                let label = if self.unknown.is_some() {
                    "核对目标应用后重新准备"
                } else {
                    "准备复制拖放"
                };
                if ui.button(label).clicked() && self.prepare(app).is_err() {
                    self.notice = Some("无法准备复制拖放，请检查配对和接收文件。");
                }
            }
            State::Preparing(_) => {
                ui.label("正在重新校验本机文件。");
                if ui.button("取消准备").clicked() {
                    self.stop(app);
                }
            }
            State::Ready(_) => {
                use super::file_drop_reservation::drag_pressed;
                let copy = !direct && drag_pressed(ui, "按住并拖出文件副本");
                let reference = !direct && drag_pressed(ui, "按住并拖出文件引用");
                if copy || reference {
                    self.start_drag(app, copy);
                } else if (can_prepare_handoff(app) || direct)
                    && source.bind.is_some()
                    && ui.button("准备一次跨机接收").clicked()
                    && self.prepare_handoff(app).is_err()
                {
                    self.notice = Some("无法准备跨机接收，请重新校验文件和配对。");
                }
            }
            State::Handoff(_) => unreachable!("handoff shown above"),
            #[cfg(target_os = "macos")]
            State::Dragging { .. } => {
                ui.label("正在复制拖放。");
            }
        }
        if let Some(notice) = self.notice {
            ui.label(notice);
        }
    }
}

fn admission_error(error: drop_admission::Error) -> anyhow::Error {
    anyhow::anyhow!("文件拖放票据已失效 ({error:?})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerglide_platform::display_layout::{Bounds, Display, DisplayId, Rotation};

    #[test]
    fn fresh_snapshot_must_match_prepared_display_geometry() -> Result<()> {
        let mut screen = Display {
            id: DisplayId(1),
            bounds: Bounds {
                left: 0.0,
                top: 0.0,
                right: 1920.0,
                bottom: 1080.0,
            },
            scale: 1.0,
            rotation: Rotation::Upright,
        };
        let layout = Layout::new(screen.id, vec![screen]).unwrap();
        let scope = Scope {
            context: drop_admission::Context {
                connection: [1; 32],
                layout_epoch: layout.local_epoch(),
                gesture_generation: 1,
                focused: true,
            },
            layout,
        };
        scope.verify_snapshot(&Layout::new(screen.id, vec![screen]).unwrap())?;
        screen.scale = 2.0;
        assert!(scope
            .verify_snapshot(&Layout::new(screen.id, vec![screen]).unwrap())
            .is_err());
        Ok(())
    }

    #[test]
    fn copy_export_requires_enrollment_and_a_visible_local_owner() -> Result<()> {
        let fixture = super::super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        assert!(!eligible(&app));
        let peer = super::super::Identity::generate()?;
        app.config.fingerprint = Some(peer.fingerprint());
        assert!(eligible(&app));
        app.window_hidden = true;
        assert!(!eligible(&app));
        app.window_hidden = false;
        app.recovery_blocked = true;
        assert!(!eligible(&app));
        app.recovery_blocked = false;
        app.close_requested = true;
        assert!(!eligible(&app));
        drop(app);
        fixture.close()
    }

    #[test]
    fn cross_machine_file_approval_requires_the_local_owner_before_native_start() -> Result<()> {
        let fixture = super::super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let peer = super::super::Identity::generate()?;
        app.config.fingerprint = Some(peer.fingerprint());
        app.page = Page::Transfers;
        assert!(!can_prepare_handoff(&app));
        app.config.allow = true;
        assert!(can_prepare_handoff(&app));
        app.child = Some(crate::lifecycle_tests::managed_child()?);
        app.active_mode = Some(SessionMode::Native);
        assert!(!can_prepare_handoff(&app));
        let worker = Arc::new(crate::WorkerSnapshot::default());
        app.worker_state = Some(worker.clone());
        app.connected = true;
        let connection = |state| worker.7.lock().unwrap().connection(state);
        connection(crate::WorkerState::Authenticated);
        app.input_state = Some(crate::WorkerInputState::Local);
        let link = crate::file_drop_reservation::Link::snapshot(&app).unwrap();
        assert!(link.local(&app));
        assert!(!eligible(&app));
        assert!(!Export::default().direct_copy(&app));
        app.input_state = Some(crate::WorkerInputState::ReceivingRemote);
        assert!(!link.local(&app));
        app.input_state = Some(crate::WorkerInputState::Local);
        connection(crate::WorkerState::Disconnected);
        connection(crate::WorkerState::Authenticated);
        assert!(!link.local(&app));
        app.child.take().unwrap().wait_with_output()?;
        drop(app);
        fixture.close()
    }
}
