//! Desktop selection and consent for one file job at a time.
use super::{
    data_access::{self, Pin},
    egui, transport, App,
};
use anyhow::{Context, Result};
use std::{io, path::PathBuf, sync::mpsc};
use transport::file_worker::{
    self, Decision, Event, FileOutcome, History, HistoryState, Job, Offer, Progress, Request,
};

const PORT: u16 = 24873;
const PAUSING: &str = "正在暂停文件传输，已暂存的数据保留。";

enum Approval {
    Receive,
    Resume,
    Decline,
}

struct Active {
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    direct: Option<super::file_drop_reservation::Link>,
    pin: Pin,
    job: Job,
    stamp: Option<file_worker::SourceStamp>,
    request: Request,
    offer: Option<Offer>,
    stopping: bool,
}

#[derive(Clone)]
struct Paused {
    pin: Pin,
    stamp: Option<file_worker::SourceStamp>,
    request: Request,
    confirmed: bool,
}

impl Active {
    fn retry(&self, id: Option<[u8; 16]>) -> Option<Paused> {
        let mut request = self.request.clone();
        if let Request::Send {
            resume_id,
            prepare_handoff,
            ..
        } = &mut request
        {
            if *prepare_handoff || self.stamp.is_none() {
                return None;
            }
            *resume_id = Some(id?);
        }
        Some(Paused {
            pin: self.pin.clone(),
            stamp: self.stamp,
            request,
            confirmed: false,
        })
    }
}

enum HistoryQuery {
    Pending(mpsc::Receiver<io::Result<History>>),
    Complete(io::Result<History>),
}

struct HistorySearch {
    directory: PathBuf,
    query: HistoryQuery,
}

#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
struct PendingCopy {
    link: super::file_drop_reservation::Link,
    expires: std::time::Instant,
    target: std::net::SocketAddr,
    receipt: transport::file_drop_link::SentReceipt,
    pin: Pin,
}

#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
struct SourceHandoff {
    pin: Pin,
    edge: String,
    layout: peerglide_platform::display_layout::Layout,
    layout_check: super::file_drop_reservation::LayoutPoll,
    reservation: super::file_drop_reservation::Reservation,
}

#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
impl SourceHandoff {
    fn new(
        app: &mut App,
        pin: Pin,
        target: std::net::SocketAddr,
        receipt: transport::file_drop_link::SentReceipt,
    ) -> Result<Self> {
        let layout = peerglide_platform::read_display_layout().context("无法读取本机显示器")?;
        let request = super::file_drop_reservation::next_request(app)?;
        let expires = std::time::Instant::now() + std::time::Duration::from_secs(60);
        Ok(Self {
            pin,
            edge: app.displayed_edge().to_owned(),
            layout,
            layout_check: super::file_drop_reservation::LayoutPoll::new(std::time::Instant::now()),
            reservation: super::file_drop_reservation::Reservation::source(
                receipt, request, target, expires,
            ),
        })
    }

    fn check_layout(&self) -> Result<()> {
        let current = peerglide_platform::read_display_layout().context("无法读取本机显示器")?;
        anyhow::ensure!(self.layout.same_configuration(&current), "显示器布局已变化");
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Panel {
    active: Option<Active>,
    paused: Option<Paused>,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    export: super::native_drop_panel::Export,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    sending_handoff: Option<SourceHandoff>,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    pending_copy: Option<PendingCopy>,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    edge: Option<super::file_edge_drop::Offer>,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    incoming_drag: Option<super::file_drop_reservation::EdgeCopy>,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    deferred_delivery: Option<super::file_drop_reservation::DeferredDelivery>,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    drop_id: Option<[u8; 16]>,
    source: String,
    destination: String,
    target: String,
    bind: String,
    resume: String,
    prepared_id: Option<[u8; 16]>,
    progress: Option<Progress>,
    notice: String,
    history_directory: String,
    history: Option<HistorySearch>,
}

impl Panel {
    /// Compact status for the sharing overview. Approval and drag handling
    /// continue to use the existing file page.
    pub(super) fn sharing_summary(&mut self, app: &mut App, ui: &mut egui::Ui) -> bool {
        let Some((name, label)) = (if let Some(active) = &self.active {
            let name = active
                .offer
                .as_ref()
                .map_or_else(|| task_label(&active.request), |offer| offer.name.as_str());
            let label = if active.stopping {
                "正在停止"
            } else if active.offer.is_some() {
                "等待接收确认"
            } else {
                "文件任务进行中"
            };
            Some((name, label))
        } else {
            self.paused.as_ref().map(|paused| {
                let label = if paused.confirmed {
                    "已暂停"
                } else {
                    "可重试"
                };
                (task_label(&paused.request), label)
            })
        }) else {
            if !self.notice.is_empty() {
                ui.add(egui::Label::new(&self.notice).truncate())
                    .on_hover_text(&self.notice);
            }
            return false;
        };
        ui.add(egui::Label::new(name).truncate())
            .on_hover_text(name);
        if let Some(progress) = self.progress {
            progress_meter(ui, progress, self.active.is_none());
        }
        ui.horizontal_wrapped(|ui| {
            ui.small(label);
            if self.active.is_some() {
                if ui
                    .add_enabled(self.can_pause(), egui::Button::new("暂停"))
                    .clicked()
                {
                    self.pause(app);
                }
            } else if ui
                .add_enabled(
                    data_access::ready(app) && !self.edge_active(),
                    egui::Button::new("继续"),
                )
                .clicked()
            {
                if let Err(error) = self.resume_paused(app) {
                    self.notice = error.to_string();
                }
            }
        });
        if !self.notice.is_empty() {
            ui.add(egui::Label::new(&self.notice).truncate())
                .on_hover_text(&self.notice);
        }
        true
    }

    pub(super) fn is_active(&self) -> bool {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if self.export.active()
            || self.sending_handoff.is_some()
            || self.deferred_delivery.is_some()
        {
            return true;
        }
        self.active.is_some() || self.edge_active()
    }

    pub(super) fn stop(&mut self, _app: &mut App) {
        self.paused = None;
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        {
            self.export.stop(_app);
            self.cancel_source_handoff(_app);
            self.stop_edge(_app);
        }
        if let Some(active) = self.active.as_mut().filter(|active| !active.stopping) {
            active.job.stop();
            active.offer = None;
            active.stopping = true;
            self.notice = "正在停止文件传输。".into();
        }
    }

    fn can_pause(&self) -> bool {
        self.active.as_ref().is_some_and(|active| {
            !active.stopping
                && !self.handoff_active()
                && match active.request {
                    Request::Send {
                        prepare_handoff: false,
                        ..
                    } => self.prepared_id.is_some(),
                    Request::Receive { .. } => true,
                    _ => false,
                }
        })
    }

    fn pause(&mut self, app: &mut App) {
        if !self.can_pause() {
            return;
        }
        let Some(active) = &self.active else {
            return;
        };
        let Some(paused) = active.retry(self.prepared_id) else {
            return;
        };
        self.stop(app);
        self.paused = Some(paused);
        self.notice = PAUSING.into();
    }

    fn resume_paused(&mut self, app: &mut App) -> Result<()> {
        let mut paused = self.paused.clone().context("没有可继续的文件任务")?;
        self.start_checked_job(app, paused.request.clone(), Some(&paused.pin), paused.stamp)?;
        // Starting a worker does not confirm the transfer. Keep the same
        // request for a retry, but retire the previous pause acknowledgement.
        paused.confirmed = false;
        self.paused = Some(paused);
        Ok(())
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    fn stop_edge(&mut self, app: &mut App) {
        if let Some(mut edge) = self.edge.take() {
            edge.cancel(app);
        }
        if let Some(ticket) = self.incoming_drag.take() {
            ticket.cancel(app);
        }
        self.deferred_delivery = None;
        self.drop_id = None;
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    pub(super) fn cancel_handoff(&mut self, app: &mut App) {
        self.stop_edge(app);
        self.cancel_source_handoff(app);
        if self.export.handoff_active() {
            self.export.stop(app);
        }
    }

    fn handoff_active(&self) -> bool {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        return self.export.handoff_active() || self.sending_handoff.is_some();
        #[cfg(not(any(all(windows, target_env = "msvc"), target_os = "macos")))]
        false
    }

    pub(super) fn tick(&mut self, app: &mut App, _ctx: &egui::Context) {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if _ctx.viewport_id() == egui::ViewportId::ROOT {
            self.tick_edge(app, _ctx);
            if let Some(delivery) = &mut self.deferred_delivery {
                let result = if receive_context(app, _ctx) {
                    delivery.tick(app)
                } else {
                    Err(anyhow::anyhow!("文件拖放会话已变化"))
                };
                match result {
                    Ok(None) => _ctx.request_repaint_after(std::time::Duration::from_millis(40)),
                    Ok(Some(outcome)) => {
                        use peerglide_platform::deferred_drop::DeferredOutcome;
                        self.deferred_delivery = None;
                        if let Some(active) = self
                            .active
                            .as_mut()
                            .filter(|job| !job.stopping && outcome != DeferredOutcome::Copied)
                        {
                            active.job.stop();
                            active.offer = None;
                            active.stopping = true;
                        }
                        self.notice = match outcome {
                            DeferredOutcome::Copied => "文件已交给目标应用。",
                            DeferredOutcome::Cancelled => "目标应用已取消，本次拖放结束。",
                            DeferredOutcome::Unknown => "请检查目标应用，结果未确认。",
                        }
                        .into();
                    }
                    Err(_) => {
                        self.deferred_delivery = None;
                        if let Some(active) = self.active.as_mut().filter(|job| !job.stopping) {
                            active.job.stop();
                            active.offer = None;
                            active.stopping = true;
                        }
                        self.notice = "拖放许可已结束，已接收的文件保留。".into();
                    }
                }
            }
            if let Some(ticket) = &mut self.incoming_drag {
                let listening = self
                    .active
                    .as_ref()
                    .filter(|a| !a.stopping && a.pin.matches(app) && a.offer.is_none());
                let context = if ticket.dragging_target() {
                    receive_context(app, _ctx)
                } else {
                    source_context(app, _ctx)
                };
                if let Some(active) = listening.filter(|_| context) {
                    match ticket.poll(app, &active.pin, None) {
                        Ok(Some(id)) => {
                            self.deferred_delivery = ticket.take_delivery();
                            self.incoming_drag = None;
                            self.drop_id = Some(id);
                        }
                        Ok(None) => {
                            _ctx.request_repaint_after(std::time::Duration::from_millis(40))
                        }
                        Err(_) => self.stop_edge(app),
                    }
                } else {
                    self.stop_edge(app);
                }
            }
            self.tick_source_handoff(app, _ctx);
        }
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        self.export.tick(app, _ctx);
        if let Some(search) = self.history.as_mut() {
            search.poll();
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| !active.stopping && !active.pin.matches(app))
        {
            self.stop(app);
        }
        if self
            .paused
            .as_ref()
            .is_some_and(|paused| !paused.pin.matches(app))
        {
            self.paused = None;
            self.notice = "配对状态已变化，请重新选择文件传输。".into();
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let finished = active.job.is_finished();
        self.progress = active.job.progress();
        while let Some(event) = active.job.poll() {
            let retryable = matches!(
                event,
                Event::Failed
                    | Event::Sent {
                        outcome: FileOutcome::Failed,
                        ..
                    }
            );
            if retryable
                && !active.stopping
                && self.paused.is_none()
                && active.pin.matches(app)
                && matches!(active.request, Request::Send { .. })
            {
                self.paused = active.retry(self.prepared_id);
            }
            self.notice = match event {
                Event::Sent {
                    outcome,
                    handoff: _handoff,
                } => {
                    if matches!(outcome, FileOutcome::Committed | FileOutcome::Declined) {
                        self.paused = None;
                    }
                    let notice = outcome_label(outcome, false);
                    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                    if let Some((target, receipt)) = _handoff.filter(|_| {
                        !active.stopping
                            && active.pin.matches(app)
                            && active.direct.as_ref().is_none_or(|link| link.local(app))
                    }) {
                        if !source_context(app, _ctx) {
                            if let Some(link) = active.direct.take() {
                                self.pending_copy = Some(PendingCopy {
                                    link,
                                    expires: std::time::Instant::now()
                                        + std::time::Duration::from_secs(60),
                                    target,
                                    receipt,
                                    pin: active.pin.clone(),
                                });
                            }
                            self.notice = notice.into();
                            continue;
                        }
                        match SourceHandoff::new(app, active.pin.clone(), target, receipt) {
                            Ok(handoff) => self.sending_handoff = Some(handoff),
                            Err(_) => {
                                self.notice = format!("{notice} 无法准备本次跨机拖动。");
                                continue;
                            }
                        }
                    }
                    notice.into()
                }
                Event::Received {
                    result,
                    bind: _bind,
                } => {
                    let outcome = result.outcome;
                    if matches!(outcome, FileOutcome::Committed | FileOutcome::Declined) {
                        self.paused = None;
                    }
                    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                    if !active.stopping && active.pin.matches(app) {
                        if let Some(file) = result.file {
                            if let Some(delivery) = &mut self.deferred_delivery {
                                if outcome != FileOutcome::Committed
                                    || active.pin.recheck(app).is_err()
                                    || delivery.submit(&active.pin, file).is_err()
                                {
                                    self.deferred_delivery = None;
                                }
                            } else {
                                let direct = active.direct.take().filter(|link| link.local(app));
                                self.export.received(
                                    app,
                                    active.pin.clone(),
                                    file,
                                    Some(_bind),
                                    direct,
                                );
                            }
                        }
                    }
                    let local = outcome_label(outcome, true);
                    if result.report_queued {
                        local.into()
                    } else {
                        format!("{local} 未能把回执送入发送队列。")
                    }
                }
                Event::Stopped => {
                    if let Some(paused) = &mut self.paused {
                        paused.confirmed = true;
                        "文件传输已暂停。继续时接收端须重新确认。".into()
                    } else {
                        "文件任务已停止。已暂存的数据保留。".into()
                    }
                }
                Event::SourceChanged => {
                    self.paused = None;
                    self.prepared_id = None;
                    "源文件内容已变化，未发送。请重新选择文件。".into()
                }
                Event::Failed => {
                    active.offer = None;
                    "传输结束，未收到成功确认。再次发送前请检查接收目录。".into()
                }
                _ if active.stopping => continue,
                Event::Prepared(id, stamp) => {
                    active.stamp = Some(stamp);
                    self.prepared_id = Some(id);
                    "文件准备完毕，正在连接接收端。".into()
                }
                Event::Listening(address) => {
                    format!(
                        "正在等待已配对电脑。发送端需填写本机 IP 和 UDP 端口 {}。",
                        address.port()
                    )
                }
                Event::Offer(offer) => {
                    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                    if self.drop_id.take().is_some_and(|id| id != offer.id)
                        || self
                            .deferred_delivery
                            .as_ref()
                            .is_some_and(|delivery| !delivery.matches_offer(offer.id, &offer.name))
                    {
                        self.deferred_delivery = None;
                        active.job.stop();
                        active.stopping = true;
                        self.notice = "文件与本次拖放不匹配，已取消。".into();
                        continue;
                    }
                    active.offer = Some(offer);
                    "收到文件请求，请选择接收、恢复或拒绝。".into()
                }
            };
        }
        if finished {
            if active.stopping && self.notice == PAUSING {
                self.notice = "暂停结果未确认，请检查接收目录。".into();
            } else if active.stopping && self.notice == "正在停止文件传输。" {
                self.notice = "文件任务已停止。请在接收端确认目录状态。".into();
            }
            self.active = None;
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            if self
                .deferred_delivery
                .as_ref()
                .is_none_or(|delivery| !delivery.submitted())
            {
                self.stop_edge(app);
            }
        }
    }

    fn start(&mut self, app: &mut App, sending: bool, prepare_handoff: bool) -> Result<()> {
        anyhow::ensure!(self.active.is_none(), "请先结束当前文件任务");
        let request = if sending {
            Request::Send {
                target: data_access::send_address(
                    &self.target,
                    data_access::default_target(app, PORT),
                )?,
                source: absolute_path(&self.source).context("请填写源文件的绝对路径")?,
                resume_id: parse_id(&self.resume)?,
                prepare_handoff,
            }
        } else {
            Request::Receive {
                bind: data_access::receive_bind(&self.bind, PORT)?,
                budget: file_worker::MAX_FILE_BYTES,
            }
        };
        self.start_job(app, request, None)
    }

    fn start_job(&mut self, app: &mut App, request: Request, expected: Option<&Pin>) -> Result<()> {
        self.start_checked_job(app, request, expected, None)
    }

    fn start_checked_job(
        &mut self,
        app: &mut App,
        request: Request,
        expected: Option<&Pin>,
        stamp: Option<file_worker::SourceStamp>,
    ) -> Result<()> {
        anyhow::ensure!(self.active.is_none(), "请先结束当前文件任务");
        anyhow::ensure!(!self.edge_active(), "请先关闭边沿发送");
        anyhow::ensure!(!self.handoff_active(), "请先撤回本次文件预约");
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        anyhow::ensure!(self.deferred_delivery.is_none(), "请先结束目标应用的拖放");
        let (pin, identity, peer) = Pin::load(app)?;
        anyhow::ensure!(
            expected.is_none_or(|expected| *expected == pin),
            "设备配对状态已变化"
        );
        let sending = matches!(request, Request::Send { .. });
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        {
            self.pending_copy = None;
        }
        let job = file_worker::start_checked(
            request.clone(),
            identity,
            data_access::job_peer(app, peer),
            app.wake_ui.clone(),
            stamp,
        )
        .context("无法启动文件后台任务")?;
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        self.export.stop(app);
        self.active = Some(Active {
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            direct: super::file_drop_reservation::Link::snapshot(app),
            pin,
            stamp,
            job,
            request,
            offer: None,
            stopping: false,
        });
        self.paused = None;
        self.progress = None;
        self.prepared_id = None;
        if sending {
            self.notice = "正在读取文件并计算分块校验。".into();
        } else {
            self.notice = "正在准备接收文件请求。".into();
        }
        Ok(())
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    fn edge_active(&self) -> bool {
        self.edge.is_some()
    }

    #[cfg(not(any(all(windows, target_env = "msvc"), target_os = "macos")))]
    fn edge_active(&self) -> bool {
        false
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    pub(super) fn begin_from_sharing(&mut self, app: &App, ctx: &egui::Context) {
        if let Err(error) = self.arm_edge(app, ctx) {
            self.notice = error.to_string();
        }
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    fn arm_edge(&mut self, app: &App, ctx: &egui::Context) -> Result<()> {
        anyhow::ensure!(
            self.active.is_none()
                && self.edge.is_none()
                && !self.export.active()
                && self.deferred_delivery.is_none(),
            "请先结束当前文件或拖放任务"
        );
        let (pin, _, _) = Pin::load(app)?;
        let target =
            data_access::send_address(&self.target, data_access::default_target(app, PORT))?;
        self.edge = Some(super::file_edge_drop::Offer::arm(app, ctx, pin, target)?);
        self.notice = "把一个文件拖到屏幕边沿的接收条。".into();
        Ok(())
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    fn tick_edge(&mut self, app: &mut App, ctx: &egui::Context) {
        let Some(offer) = self.edge.as_mut() else {
            return;
        };
        let now = std::time::Instant::now();
        let unavailable = ctx.input(|input| {
            input.viewport().close_requested() || input.viewport().minimized == Some(true)
        });
        let target =
            data_access::send_address(&self.target, data_access::default_target(app, PORT));
        if unavailable || !offer.current(app, now) || target.ok() != Some(offer.target) {
            self.stop_edge(app);
            self.notice = "边沿发送许可已结束。".into();
            return;
        }
        if let Err(error) = offer.check_layout_if_due(now) {
            self.stop_edge(app);
            self.notice = error.to_string();
            return;
        }
        let (source, resume_id) = match offer.advance(app) {
            Ok(Some(file)) => file,
            Ok(None) => return,
            Err(error) => {
                self.stop_edge(app);
                self.notice = error.to_string();
                return;
            }
        };
        let offer = self.edge.take().expect("edge offer is present");
        let request = Request::Send {
            target: offer.target,
            source,
            resume_id,
            prepare_handoff: resume_id.is_some() && !offer.deferred(),
        };
        if let Err(error) = self.start_job(app, request, Some(&offer.pin)) {
            self.notice = error.to_string();
        } else if let Some(Active {
            request: Request::Send {
                prepare_handoff, ..
            },
            ..
        }) = &mut self.active
        {
            // Only the original worker may mint a drag receipt. Pause/retry
            // preserves the file ID but must never replay the gesture.
            *prepare_handoff = false;
        }
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    fn cancel_source_handoff(&mut self, app: &mut App) {
        self.pending_copy = None;
        if let Some(handoff) = self.sending_handoff.take() {
            handoff.reservation.cancel(app);
            self.notice = "本次跨机拖动已结束，另一台电脑保留已接收文件。".into();
        }
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    fn tick_source_handoff(&mut self, app: &mut App, ctx: &egui::Context) {
        use super::file_drop_reservation::Status;
        if let Some(pending) = self.pending_copy.take() {
            if pending.expires <= std::time::Instant::now()
                || app.page != super::Page::Transfers
                || !pending.link.local(app)
                || !pending.pin.matches(app)
            {
                return;
            }
            if !source_context(app, ctx) {
                self.pending_copy = Some(pending);
                return;
            }
            let result = SourceHandoff::new(app, pending.pin, pending.target, pending.receipt);
            match result {
                Ok(handoff) => self.sending_handoff = Some(handoff),
                Err(_) => self.notice = "文件已接收，无法准备本次跨机拖动。".into(),
            }
        }
        let Some(handoff) = &mut self.sending_handoff else {
            return;
        };
        let valid = source_context(app, ctx)
            && handoff.pin.matches(app)
            && handoff.edge == app.displayed_edge();
        if !valid {
            self.cancel_source_handoff(app);
            return;
        }
        let now = std::time::Instant::now();
        if handoff.layout_check.check(&handoff.layout, now).is_err()
            || handoff.reservation.tick(app, &handoff.pin, now).is_err()
        {
            self.cancel_source_handoff(app);
        } else if matches!(handoff.reservation.status(), Status::SourceReleased) {
            self.sending_handoff = None;
            self.notice = "已将释放交给另一台电脑，请在目标应用确认文件。".into();
        }
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    fn source_handoff_ui(&mut self, app: &mut App, ui: &mut egui::Ui) {
        use super::file_drop_reservation::Status;
        let Some(handoff) = &mut self.sending_handoff else {
            return;
        };
        if ui.button("取消跨机拖动").clicked() {
            self.cancel_source_handoff(app);
            return;
        }
        match handoff.reservation.status() {
            Status::WaitingForWorker => {
                ui.label("请让另一台电脑准备跨机接收，然后连接键鼠。");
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
            Status::Press => {
                if super::file_drop_reservation::drag_pressed(ui, "按住并拖向切换边沿") {
                    let result = handoff.check_layout().and_then(|()| {
                        handoff
                            .reservation
                            .press(app, &handoff.pin, std::time::Instant::now())
                    });
                    if result.is_err() {
                        self.cancel_source_handoff(app);
                    }
                }
            }
            Status::Confirming => {
                ui.label("等待键鼠会话确认。");
            }
            Status::SourceArmed => {
                ui.label("保持按住，拖向切换边沿。");
            }
            Status::SourceCommitted => {
                ui.label("已交给另一台电脑，移动到目标后释放。");
            }
            Status::SourceReleased => (),
            Status::Listening(_) | Status::Matched => unreachable!("receive reservation in sender"),
        }
    }

    fn decide(&mut self, app: &App, choice: Approval) -> Result<()> {
        let active = self.active.as_mut().context("没有待处理的文件")?;
        let (pin, _, _) = Pin::load(app)?;
        anyhow::ensure!(active.pin == pin && !active.stopping, "设备配对状态已变化");
        let decision = match choice {
            Approval::Receive | Approval::Resume => Decision::Accept {
                directory: absolute_path(&self.destination).context("请填写接收目录的绝对路径")?,
                resume: matches!(choice, Approval::Resume),
            },
            Approval::Decline => Decision::Decline,
        };
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if let Some(delivery) = &mut self.deferred_delivery {
            if matches!(choice, Approval::Receive) {
                anyhow::ensure!(
                    active
                        .offer
                        .as_ref()
                        .is_some_and(|offer| delivery.matches_offer(offer.id, &offer.name)),
                    "文件与本次拖放不匹配"
                );
                delivery.approve()?;
            } else {
                self.deferred_delivery = None;
            }
        }
        if active.job.decide(decision).is_err() {
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            {
                self.deferred_delivery = None;
            }
            anyhow::bail!("本次文件请求已结束");
        }
        active.offer = None;
        self.notice = "正在处理本次文件请求。".into();
        Ok(())
    }

    pub(super) fn ui(&mut self, app: &mut App, ui: &mut egui::Ui) {
        let paired = data_access::ready(app);
        let ready = paired && !self.handoff_active();
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        let ready = ready && self.deferred_delivery.is_none();
        if !paired {
            ui.vertical_centered(|ui| {
                super::visual_assets::handoff_art(ui, super::icons::Icon::Folder);
                ui.add_space(10.0);
                ui.label("文件共享需要已配对的电脑及可写窗口。");
                let action = app.workspace_view().action;
                if action == super::desktop_state::Action::AddDevice
                    && ui.add(super::desktop_style::primary("添加电脑")).clicked()
                {
                    app.workspace_action(action);
                }
                ui.add_space(12.0);
            });
        }
        if ready && self.active.is_none() && !self.edge_active() {
            let dropped = ui.input(|input| {
                let files = &input.raw.dropped_files;
                if files.len() != 1 {
                    return None;
                }
                files[0].path().to_str().map(str::to_owned)
            });
            if let Some(path) = dropped {
                self.source = path;
            }
        }
        let idle_result = self.active.is_none()
            && self.paused.is_none()
            && (self.progress.is_some() || !self.notice.is_empty());
        if idle_result {
            super::desktop_style::card(ui).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.strong("传输结果");
                if let Some(progress) = self.progress {
                    progress_meter(ui, progress, false);
                }
                if !self.notice.is_empty() {
                    ui.label(&self.notice);
                }
            });
            ui.add_space(12.0);
        }
        if paired && self.active.is_none() && self.paused.is_none() {
            self.file_request_controls(app, ui, ready);
        }
        self.transfer_controls(app, ui, ready, idle_result);
        if paired && self.active.is_none() && self.paused.is_some() {
            ui.collapsing("其他文件任务", |ui| {
                self.file_request_controls(app, ui, ready)
            });
        }
    }

    fn file_request_controls(&mut self, app: &mut App, ui: &mut egui::Ui, ready: bool) {
        ui.add_enabled_ui(ready && !self.edge_active(), |ui| {
            ui.strong("发送文件");
            ui.add(
                egui::TextEdit::singleline(&mut self.source)
                    .hint_text("源文件绝对路径，可拖入单个本机文件"),
            );
            let hint = data_access::default_target(app, PORT)
                .map_or_else(|| format!("IP:{PORT}"), |address| address.to_string());
            ui.label("接收端地址");
            ui.add(egui::TextEdit::singleline(&mut self.target).hint_text(hint));
            ui.collapsing("手动续传", |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.resume).hint_text("续传编号"));
            });
            if ui
                .add(super::desktop_style::primary("发送选定文件"))
                .clicked()
            {
                let result = self.start(app, true, false);
                if let Err(error) = result {
                    self.notice = error.to_string();
                }
            }
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            if ui
                .add_enabled(
                    source_context(app, ui.ctx()),
                    egui::Button::new("发送并准备跨机拖动"),
                )
                .clicked()
            {
                if let Err(error) = self.start(app, true, true) {
                    self.notice = error.to_string();
                }
            }
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            if ui
                .add_enabled(!self.export.active(), egui::Button::new("开启一次边沿发送"))
                .clicked()
            {
                if let Err(error) = self.arm_edge(app, ui.ctx()) {
                    self.notice = error.to_string();
                }
            }
            ui.add_space(8.0);
            ui.strong("接收文件");
            ui.label("本机监听地址");
            ui.add(
                egui::TextEdit::singleline(&mut self.bind)
                    .hint_text(format!("留空自动监听 IPv4 / IPv6，端口 {PORT}")),
            );
            if ui.button("等待文件请求").clicked() {
                let result = self.start(app, false, false);
                #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                if result.is_ok() && super::file_edge_drop::native_session(app) {
                    self.incoming_drag =
                        super::file_drop_reservation::EdgeCopy::begin(app, false, None).ok();
                }
                if let Err(error) = result {
                    self.notice = error.to_string();
                }
            }
        });
    }

    fn transfer_controls(
        &mut self,
        app: &mut App,
        ui: &mut egui::Ui,
        ready: bool,
        idle_result: bool,
    ) {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if let Some(offer) = &self.edge {
            if ui.button("取消边沿发送").clicked() {
                self.stop_edge(app);
                self.notice = "边沿发送已取消。".into();
            } else {
                offer.show(ui.ctx());
            }
        }
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        self.source_handoff_ui(app, ui);
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if self.deferred_delivery.is_some() && self.active.is_none() {
            ui.label("等待目标应用完成本次复制。");
            if ui.button("取消目标交付").clicked() {
                self.deferred_delivery = None;
                self.notice = "目标交付已取消，已接收文件保留。".into();
            }
        }
        if let Some(paused) = self.paused.as_ref().filter(|_| self.active.is_none()) {
            let name = task_label(&paused.request).to_owned();
            let confirmed = paused.confirmed;
            super::desktop_style::card(ui).show(ui, |ui| {
                let enable_resume = ready && !self.edge_active();
                let resume =
                    task_header(ui, &name, super::icons::Icon::Play, "继续", enable_resume);
                if resume {
                    if let Err(error) = self.resume_paused(app) {
                        self.notice = error.to_string();
                    }
                }
                if let Some(progress) = self.progress {
                    progress_meter(ui, progress, confirmed);
                }
                ui.horizontal_wrapped(|ui| {
                    let label = if confirmed { "已暂停" } else { "可重试" };
                    super::desktop_style::pill(ui, label, super::desktop_style::Tone::Neutral);
                    if ui.button("结束任务").clicked() {
                        self.paused = None;
                        self.notice = "文件任务已结束。接收端已暂存的数据保留。".into();
                    }
                });
                ui.weak("接收端须重新等待请求。有暂存记录时选择恢复。退出应用后需重新发起任务。");
            });
        }
        if let Some(id) = self.prepared_id {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("续传编号 {}", encode_id(id)));
                if ui.button("复制编号").clicked() {
                    ui.ctx().copy_text(encode_id(id));
                }
            });
        }
        if self.active.is_some() {
            super::desktop_style::card(ui).show(ui, |ui| self.active_ui(app, ui));
        }
        if !idle_result && !self.notice.is_empty() {
            ui.label(&self.notice);
        }
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if self.active.is_none()
            && !self.edge_active()
            && self.sending_handoff.is_none()
            && self.deferred_delivery.is_none()
        {
            self.export.ui(app, ui);
        }
        ui.collapsing("接收历史与配额", |ui| {
            self.history_ui(app, ui);
        });
    }

    fn history_ui(&mut self, app: &App, ui: &mut egui::Ui) {
        let pending = self
            .history
            .as_ref()
            .is_some_and(|search| matches!(search.query, HistoryQuery::Pending(_)));
        let enabled = !pending
            && !app.resource_check_mode
            && !app.quit_check_mode
            && !app.close_requested
            && !app.exit_confirmed;
        ui.add_enabled_ui(enabled, |ui| {
            ui.label("接收目录");
            ui.add(
                egui::TextEdit::singleline(&mut self.history_directory)
                    .hint_text(&self.destination),
            );
            if ui.button("查询接收历史").clicked() {
                let result = self.start_history(app);
                if let Err(error) = result {
                    self.notice = error.to_string();
                }
            }
        });
        if let Some(search) = &self.history {
            ui.weak(search.directory.display().to_string());
            match &search.query {
                HistoryQuery::Pending(_) => {
                    ui.label("正在读取接收账本。");
                }
                HistoryQuery::Complete(Ok(history)) => render_history(ui, history),
                HistoryQuery::Complete(Err(_)) => {
                    ui.label("无法读取接收账本。请检查目录是否存在或正在接收文件。");
                }
            }
        }
    }

    fn start_history(&mut self, app: &App) -> Result<()> {
        let text = if self.history_directory.is_empty() {
            &self.destination
        } else {
            &self.history_directory
        };
        let directory = absolute_path(text).context("请填写接收目录的绝对路径")?;
        let events = file_worker::inspect_history(directory.clone(), app.wake_ui.clone())
            .context("无法查询接收历史")?;
        self.history = Some(HistorySearch {
            directory,
            query: HistoryQuery::Pending(events),
        });
        Ok(())
    }

    fn active_ui(&mut self, app: &mut App, ui: &mut egui::Ui) {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if let Some(ticket) = &mut self.incoming_drag {
            if ticket.target_ui(app, ui).is_err() {
                self.stop_edge(app);
                self.notice = "目标拖放已取消。".into();
            }
        }
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let stopping = active.stopping;
        let can_pause = self.can_pause();
        let name = active
            .offer
            .as_ref()
            .map_or_else(|| task_label(&active.request), |offer| offer.name.as_str());
        let pause = task_header(ui, name, super::icons::Icon::Pause, "暂停", can_pause);
        if let Some(progress) = self.progress {
            progress_meter(ui, progress, false);
        }
        if let Some(offer) = &active.offer {
            ui.separator();
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            if self.deferred_delivery.is_some() {
                ui.weak("接收并校验后，目标应用将获得同名副本。恢复暂存文件会取消拖放。");
            }
            ui.label(format!("{} 字节", offer.size));
            ui.label(format!("续传编号 {}", encode_id(offer.id)));
            ui.weak("每个接收目录累计配额 8 GiB。已存在的文件会保留。");
            ui.add(
                egui::TextEdit::singleline(&mut self.destination)
                    .hint_text("已有接收目录的绝对路径"),
            );
            ui.horizontal_wrapped(|ui| {
                for (label, approval) in [
                    ("接收文件", Approval::Receive),
                    ("恢复已暂存文件", Approval::Resume),
                    ("拒绝", Approval::Decline),
                ] {
                    if ui.button(label).clicked() {
                        let result = self.decide(app, approval);
                        if let Err(error) = result {
                            self.notice = error.to_string();
                        }
                    }
                }
            });
        }
        if pause {
            self.pause(app);
        }
        if ui
            .add_enabled(!stopping, egui::Button::new("停止文件任务"))
            .clicked()
        {
            self.stop(app);
        }
    }
}

fn task_label(request: &Request) -> &str {
    match request {
        Request::Send { source, .. } => source
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("发送文件"),
        Request::Receive { .. } => "接收文件",
    }
}

fn task_header(
    ui: &mut egui::Ui,
    name: &str,
    action: super::icons::Icon,
    label: &str,
    enabled: bool,
) -> bool {
    let size = egui::vec2(ui.available_width(), 42.0);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(38.0), egui::Sense::hover());
            let (fill, ink) = super::desktop_style::selection_colors(ui);
            ui.painter().rect_filled(rect, 8.0, fill);
            super::icons::Icon::Log.paint(ui.painter(), rect.shrink(8.0), ink);
            let title_width = (ui.available_width() - 72.0).max(1.0);
            super::desktop_ui::left_text_slot(
                ui,
                title_width,
                38.0,
                super::desktop_style::semibold(name, 18.0),
            )
            .on_hover_text(name);
            ui.add_enabled_ui(enabled, |ui| {
                super::shell_ui::icon_button(ui, action, label, true)
            })
            .inner
            .clicked()
        },
    )
    .inner
}

fn progress_meter(ui: &mut egui::Ui, progress: Progress, paused: bool) {
    let ratio = if progress.total == 0 {
        1.0
    } else {
        (progress.bytes as f32 / progress.total as f32).clamp(0.0, 1.0)
    };
    let mut bar = egui::ProgressBar::new(ratio).show_percentage();
    if paused {
        bar = bar.fill(super::desktop_style::tokens::muted_color(
            ui.visuals().dark_mode,
        ));
    }
    ui.add(bar);
    let label = if progress.verified_locally {
        "本机已校验"
    } else {
        "已排队发送或匹配续传"
    };
    ui.weak(format!(
        "{label} {} / {} 字节",
        progress.bytes, progress.total
    ));
}

impl HistorySearch {
    fn poll(&mut self) {
        let HistoryQuery::Pending(events) = &self.query else {
            return;
        };
        let result = match events.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("receive history worker ended"))
            }
        };
        self.query = HistoryQuery::Complete(result);
    }
}

#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
fn source_context(app: &App, ctx: &egui::Context) -> bool {
    data_access::ready(app)
        && app.page == super::Page::Transfers
        && !app.routed_active
        && (app.child.is_none() || app.active_mode == Some(super::SessionMode::Native))
        && !app.window_hidden
        && !app.recovery_blocked
        && !app.input_terminal
        && app.stopping.is_none()
        && ctx.input(|input| {
            input.focused
                && !input.viewport().close_requested()
                && !input.viewport().minimized.unwrap_or(false)
        })
}

// The OS copy can move to another foreground application. The independent
// file permission and worker must remain valid until delivery completes.
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
fn receive_context(app: &App, ctx: &egui::Context) -> bool {
    data_access::ready(app)
        && app.config.allow
        && app.page == super::Page::Transfers
        && app.active_mode == Some(super::SessionMode::Native)
        && !app.routed_active
        && !app.window_hidden
        && !app.recovery_blocked
        && !app.input_terminal
        && app.stopping.is_none()
        && ctx.input(|input| {
            !input.viewport().close_requested() && !input.viewport().minimized.unwrap_or(false)
        })
}

fn render_history(ui: &mut egui::Ui, history: &History) {
    ui.label(format!(
        "配额已预留 {} / {} 字节",
        history.inventory.reserved_bytes,
        file_worker::MAX_FILE_BYTES,
    ));
    if history.entries.is_empty() {
        ui.label("此目录暂无接收记录。");
    }
    for entry in &history.entries {
        let name = entry.name.as_deref().unwrap_or("名称未记录");
        let state = match entry.state {
            HistoryState::Reserved => "已预留",
            HistoryState::Staged => "保有暂存",
            HistoryState::PublicationUnconfirmed => "发布结果未确认",
        };
        ui.label(format!("{name} · {} 字节 · {state}", entry.size));
        ui.weak(format!("续传编号 {}", encode_id(entry.id)));
    }
}

fn absolute_path(text: &str) -> Result<PathBuf> {
    let path = PathBuf::from(text);
    anyhow::ensure!(path.is_absolute(), "请输入绝对路径");
    Ok(path)
}

fn encode_id(id: [u8; 16]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(32);
    for byte in id {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn parse_id(text: &str) -> Result<Option<[u8; 16]>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    anyhow::ensure!(
        text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "续传编号须为 32 位十六进制字符"
    );
    let mut id = [0; 16];
    for (index, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)?;
    }
    anyhow::ensure!(id != [0; 16], "续传编号无效");
    Ok(Some(id))
}

fn outcome_label(outcome: FileOutcome, receiving: bool) -> &'static str {
    match outcome {
        FileOutcome::Committed if receiving => "本机已校验并保存文件。",
        FileOutcome::Committed => "接收端已确认保存文件。",
        FileOutcome::Declined => "接收端已拒绝本次文件。",
        FileOutcome::Failed => "接收端未能接收或校验本次文件。",
        FileOutcome::Unknown => "文件保存结果未确认，请检查接收目录。",
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    mod captures;
    use super::*;
    use std::time::{Duration, Instant};
    use transport::data::ReceiveBind;

    fn next_event(job: &mut Job) -> Result<Event> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(event) = job.poll() {
                return Ok(event);
            }
            anyhow::ensure!(Instant::now() < deadline, "file worker event timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn finish_sender(panel: &mut Panel, app: &mut App, ctx: &egui::Context) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.active.is_some() {
            panel.tick(app, ctx);
            anyhow::ensure!(Instant::now() < deadline, "file sender did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn assert_pause_feedback(
        panel: &mut Panel,
        app: &mut App,
        ctx: &egui::Context,
        confirmed: bool,
    ) {
        fn has_label(shape: &egui::epaint::Shape, label: &str) -> bool {
            match shape {
                egui::epaint::Shape::Text(text) => text.galley.job.text == label,
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().any(|shape| has_label(shape, label))
                }
                _ => false,
            }
        }
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            panel.transfer_controls(app, ui, true, false);
        });
        let painted = |label| {
            output
                .shapes
                .iter()
                .any(|paint| has_label(&paint.shape, label))
        };
        let paused_badge = painted("已暂停");
        let retry_badge = painted("可重试");
        output.drop_without_applying_deltas();
        assert_eq!(paused_badge, confirmed, "incorrect pause badge");
        assert_eq!(retry_badge, !confirmed, "incorrect retry badge");
    }

    #[test]
    fn unpair_stops_the_idle_file_listener_without_another_gui_tick() -> Result<()> {
        let fixture = super::super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        transport::Identity::create(&app.identity_dir())?;
        let peer = transport::Identity::generate()?;
        let path = app.dir.join("trusted-peer.crt.der");
        std::fs::write(&path, &peer.certificate)?;
        app.config.fingerprint = Some(peer.fingerprint());
        let mut panel = Panel::default();
        panel.start_job(
            &mut app,
            Request::Receive {
                bind: ReceiveBind::Explicit("127.0.0.1:0".parse()?),
                budget: file_worker::MAX_FILE_BYTES,
            },
            None,
        )?;
        let job = &mut panel.active.as_mut().context("missing file job")?.job;
        assert!(matches!(next_event(job)?, Event::Listening(_)));
        std::fs::remove_file(path)?;
        assert!(matches!(next_event(job)?, Event::Failed));
        drop(panel);
        drop(app);
        fixture.close()
    }

    #[test]
    fn pause_keeps_a_file_receive_failure_visible() -> Result<()> {
        let fixture = super::super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let receiver = transport::Identity::create(&app.identity_dir())?;
        let peer = transport::Identity::generate()?;
        std::fs::write(app.dir.join("trusted-peer.crt.der"), &peer.certificate)?;
        app.config.fingerprint = Some(peer.fingerprint());
        let source = fixture.path.join("source.bin");
        let destination = fixture.path.join("not-a-directory");
        std::fs::write(&source, b"file receive fixture")?;
        std::fs::write(&destination, b"leave this local file intact")?;

        let mut panel = Panel::default();
        panel.start_job(
            &mut app,
            Request::Receive {
                bind: ReceiveBind::Explicit("127.0.0.1:0".parse()?),
                budget: file_worker::MAX_FILE_BYTES,
            },
            None,
        )?;
        let Event::Listening(target) =
            next_event(&mut panel.active.as_mut().context("missing receiver")?.job)?
        else {
            anyhow::bail!("file receiver did not listen");
        };
        let mut sender = file_worker::start(
            Request::Send {
                target,
                source,
                resume_id: None,
                prepare_handoff: false,
            },
            peer,
            receiver.certificate,
            std::sync::Arc::new(|| {}),
        )?;
        assert!(matches!(next_event(&mut sender)?, Event::Prepared(_, _)));
        let ctx = crate::tests::ui_context();
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.active.as_ref().is_some_and(|job| job.offer.is_none()) {
            panel.tick(&mut app, &ctx);
            anyhow::ensure!(Instant::now() < deadline, "file offer did not arrive");
            std::thread::sleep(Duration::from_millis(5));
        }
        panel.destination = destination.to_str().context("destination path")?.into();
        panel.decide(&app, Approval::Receive)?;
        assert!(matches!(
            next_event(&mut sender)?,
            Event::Sent {
                outcome: FileOutcome::Failed,
                ..
            }
        ));
        // The received result is queued, but the UI has yet to read it.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !panel
            .active
            .as_ref()
            .context("missing receiver")?
            .job
            .is_finished()
        {
            anyhow::ensure!(Instant::now() < deadline, "file receiver did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        panel.pause(&mut app);
        panel.tick(&mut app, &ctx);
        assert_eq!(panel.notice, outcome_label(FileOutcome::Failed, true));
        assert!(panel.paused.is_some() && panel.active.is_none());
        assert_pause_feedback(&mut panel, &mut app, &ctx, false);
        assert_eq!(
            std::fs::read(&destination)?,
            b"leave this local file intact"
        );
        drop(sender);
        drop(panel);
        drop(app);
        fixture.close()
    }

    #[test]
    fn paused_send_rechecks_pairing_and_requires_new_approval() -> Result<()> {
        retry_send(Interruption::Pause, false)
    }

    #[test]
    fn interrupted_first_send_retains_the_request_for_explicit_retry() -> Result<()> {
        retry_send(Interruption::Disconnect, false)
    }

    #[test]
    fn failed_receiver_storage_retains_the_first_send_for_explicit_retry() -> Result<()> {
        retry_send(Interruption::Storage, false)
    }

    #[test]
    fn stopped_or_declined_first_send_does_not_offer_retry() -> Result<()> {
        retry_send(Interruption::Decline, false)?;
        retry_send(Interruption::StopAfterFailure, false)
    }

    #[test]
    fn retry_refuses_replaced_source_before_offering_it() -> Result<()> {
        retry_send(Interruption::Disconnect, true)
    }

    enum Interruption {
        Pause,
        Disconnect,
        Storage,
        Decline,
        StopAfterFailure,
    }

    fn retry_send(interruption: Interruption, replace: bool) -> Result<()> {
        let fixture = super::super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let sender = transport::Identity::create(&app.identity_dir())?;
        let receiver_identity = fixture.path.join("receiver-identity");
        let peer = transport::Identity::create(&receiver_identity)?;
        std::fs::write(app.dir.join("trusted-peer.crt.der"), &peer.certificate)?;
        app.config.fingerprint = Some(peer.fingerprint());
        let source = fixture.path.join("pause-source.bin");
        let destination = fixture.path.join("received");
        let contents = b"pause and resume regression";
        std::fs::write(&source, contents)?;
        std::fs::create_dir(&destination)?;
        let listen = |address| {
            file_worker::start(
                Request::Receive {
                    bind: ReceiveBind::Explicit(address),
                    budget: file_worker::MAX_FILE_BYTES,
                },
                transport::Identity::load(&receiver_identity)?,
                sender.certificate.clone(),
                std::sync::Arc::new(|| {}),
            )
        };
        let mut first_receiver = listen("127.0.0.1:0".parse()?)?;
        let Event::Listening(target) = next_event(&mut first_receiver)? else {
            anyhow::bail!("file receiver did not listen");
        };
        let mut panel = Panel::default();
        panel.start_job(
            &mut app,
            Request::Send {
                target,
                source: source.clone(),
                resume_id: None,
                prepare_handoff: false,
            },
            None,
        )?;
        let ctx = crate::tests::ui_context();
        let Event::Offer(first_offer) = next_event(&mut first_receiver)? else {
            anyhow::bail!("file receiver did not see the initial offer");
        };
        panel.tick(&mut app, &ctx);
        let prepared_id = Some(first_offer.id);
        assert_eq!(panel.prepared_id, prepared_id);
        if matches!(interruption, Interruption::Pause) {
            panel.pause(&mut app);
            assert!(panel.paused.is_some());
            finish_sender(&mut panel, &mut app, &ctx)?;
            assert_pause_feedback(&mut panel, &mut app, &ctx, true);
            assert!(matches!(next_event(&mut first_receiver)?, Event::Failed));
        } else if matches!(interruption, Interruption::Decline) {
            first_receiver.decide(Decision::Decline)?;
            assert!(matches!(
                next_event(&mut first_receiver)?,
                Event::Received { result, .. } if result.outcome == FileOutcome::Declined
            ));
            finish_sender(&mut panel, &mut app, &ctx)?;
            assert_eq!(panel.notice, outcome_label(FileOutcome::Declined, false));
            assert!(panel.paused.is_none());
            drop(first_receiver);
            drop(panel);
            drop(app);
            return fixture.close();
        } else if matches!(
            interruption,
            Interruption::Storage | Interruption::StopAfterFailure
        ) {
            let blocked = fixture.path.join("not-a-directory");
            std::fs::write(&blocked, b"keep")?;
            first_receiver.decide(Decision::Accept {
                directory: blocked.clone(),
                resume: false,
            })?;
            assert!(matches!(
                next_event(&mut first_receiver)?,
                Event::Received { result, .. }
                    if result.outcome == FileOutcome::Failed && result.report_queued
            ));
            if matches!(interruption, Interruption::StopAfterFailure) {
                let job = &panel.active.as_ref().context("missing sender")?.job;
                let deadline = Instant::now() + Duration::from_secs(5);
                while !job.is_finished() {
                    anyhow::ensure!(Instant::now() < deadline, "file sender did not finish");
                    std::thread::sleep(Duration::from_millis(5));
                }
                panel.stop(&mut app);
            }
            finish_sender(&mut panel, &mut app, &ctx)?;
            assert_eq!(std::fs::read(blocked)?, b"keep");
            assert_eq!(panel.notice, outcome_label(FileOutcome::Failed, false));
            if matches!(interruption, Interruption::StopAfterFailure) {
                assert!(panel.paused.is_none());
                drop(first_receiver);
                drop(panel);
                drop(app);
                return fixture.close();
            }
            assert!(panel.paused.is_some(), "storage failure lost retry");
            assert_pause_feedback(&mut panel, &mut app, &ctx, false);
        } else {
            first_receiver.stop();
            assert!(matches!(next_event(&mut first_receiver)?, Event::Stopped));
            finish_sender(&mut panel, &mut app, &ctx)?;
            assert!(panel.paused.is_some(), "first interruption lost retry");
            assert_pause_feedback(&mut panel, &mut app, &ctx, false);
        }
        assert!(first_receiver.decide(Decision::Decline).is_err());
        drop(first_receiver);

        panel.source = "changed source field".into();
        panel.resume = encode_id([99; 16]);
        let paused = panel.paused.as_ref().context("pause record lost")?;
        assert!(matches!(
            &paused.request,
            Request::Send {
                target: saved_target,
                source: saved_source,
                resume_id,
                prepare_handoff: false,
            } if *saved_target == target && *saved_source == source && *resume_id == prepared_id
        ));

        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        {
            use peerglide_platform::display_layout::{
                Bounds, Display, DisplayId, Layout, Rotation,
            };
            let display = Display {
                id: DisplayId(1),
                bounds: Bounds {
                    left: 0.0,
                    top: 0.0,
                    right: 1200.0,
                    bottom: 900.0,
                },
                scale: 1.0,
                rotation: Rotation::Upright,
            };
            let layout = Layout::new(display.id, vec![display]).expect("valid test display layout");
            panel.edge = Some(super::super::file_edge_drop::Offer::with_layout(
                &ctx,
                paused.pin.clone(),
                target,
                peerglide_protocol::Edge::Right,
                layout,
            )?);
            let error = panel.resume_paused(&mut app).unwrap_err();
            assert_eq!(error.to_string(), "请先关闭边沿发送");
            assert!(panel.edge.is_some() && panel.paused.is_some() && panel.active.is_none());
            panel.edge = None;
        }

        app.config.fingerprint = Some(transport::Identity::generate()?.fingerprint());
        assert!(panel.resume_paused(&mut app).is_err());
        assert!(panel.paused.is_some() && panel.active.is_none());
        app.config.fingerprint = Some(peer.fingerprint());

        if replace {
            std::fs::write(&source, vec![0; contents.len()])?;
            panel.resume_paused(&mut app)?;
            finish_sender(&mut panel, &mut app, &ctx)?;
            assert!(panel.paused.is_none() && panel.prepared_id.is_none());
            assert!(panel.notice.contains("源文件内容已变化"));
            assert!(std::fs::read_dir(&destination)?.next().is_none());
            drop(panel);
            drop(app);
            return fixture.close();
        }
        let mut interrupted_receiver = listen(target)?;
        assert!(matches!(
            next_event(&mut interrupted_receiver)?,
            Event::Listening(_)
        ));
        panel.resume_paused(&mut app)?;
        let Event::Offer(interrupted_offer) = next_event(&mut interrupted_receiver)? else {
            anyhow::bail!("receiver did not see the first continuation attempt");
        };
        assert_eq!(interrupted_offer.id, first_offer.id);
        interrupted_receiver.stop();
        assert!(matches!(
            next_event(&mut interrupted_receiver)?,
            Event::Stopped
        ));
        drop(interrupted_receiver);
        finish_sender(&mut panel, &mut app, &ctx)?;
        assert!(
            panel.paused.is_some(),
            "a failed continuation must retain the paused request"
        );
        assert!(!panel.notice.starts_with("文件传输已暂停。"));
        assert_pause_feedback(&mut panel, &mut app, &ctx, false);

        let mut resumed_receiver = listen(target)?;
        assert!(
            matches!(next_event(&mut resumed_receiver)?, Event::Listening(address) if address == target)
        );
        panel.resume_paused(&mut app)?;
        assert!(matches!(
            &panel.active.as_ref().context("resumed sender missing")?.request,
            Request::Send {
                target: saved_target,
                source: saved_source,
                resume_id,
                prepare_handoff: false,
            } if *saved_target == target && *saved_source == source && *resume_id == prepared_id
        ));
        let Event::Offer(resumed_offer) = next_event(&mut resumed_receiver)? else {
            anyhow::bail!("file receiver did not see the new offer");
        };
        assert_eq!(resumed_offer.id, first_offer.id);
        assert!(std::fs::read_dir(&destination)?.next().is_none());
        resumed_receiver.decide(Decision::Accept {
            directory: destination.clone(),
            resume: false,
        })?;
        assert!(
            matches!(next_event(&mut resumed_receiver)?, Event::Received { result, .. } if result.outcome == FileOutcome::Committed && result.report_queued)
        );
        finish_sender(&mut panel, &mut app, &ctx)?;
        assert!(panel.paused.is_none());
        assert_eq!(panel.notice, outcome_label(FileOutcome::Committed, false));
        assert_eq!(
            std::fs::read(destination.join("pause-source.bin"))?,
            contents
        );
        drop(resumed_receiver);
        assert_eq!(panel.prepared_id, prepared_id);
        panel.bind = "127.0.0.1:0".into();
        assert!(panel.start(&mut app, false, false).is_err());
        assert_eq!(panel.prepared_id, prepared_id);
        panel.bind = target.to_string();
        panel.start(&mut app, false, false)?;
        assert_eq!(panel.prepared_id, None);
        panel.stop(&mut app);
        finish_sender(&mut panel, &mut app, &ctx)?;
        drop(panel);
        drop(app);
        fixture.close()
    }

    #[test]
    fn resume_id_round_trips_and_rejects_unbounded_or_malformed_input() -> Result<()> {
        let id = [127; 16];
        assert_eq!(parse_id(&encode_id(id))?, Some(id));
        assert_eq!(parse_id(&encode_id(id).to_uppercase())?, Some(id));
        assert_eq!(parse_id(" ")?, None);
        assert!(parse_id(&encode_id([0; 16])).is_err());
        assert!(parse_id("屏跃").is_err());
        assert!(parse_id(&"a".repeat(1024)).is_err());
        assert!(absolute_path("relative.bin").is_err());
        Ok(())
    }
}
