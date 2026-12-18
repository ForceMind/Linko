//! Receive-side file approval coordinated through one live managed worker.
use peerglide_protocol::{
    file_drop_ipc::Event,
    worker::{WorkerInputState, WorkerState},
};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const EVENT_LIMIT: usize = 8;

/// Use the actual press event, not the cursor's position at the end of a frame.
/// The receiving landing label is hover-only. Source buttons own a drag.
pub(super) fn owns_press(target: &eframe::egui::Response) -> bool {
    use eframe::egui::{Event, PointerButton};

    target.enabled()
        && target.ctx.input(|input| {
            if !input.focused || !input.pointer.primary_down() {
                return false;
            }
            if [
                PointerButton::Secondary,
                PointerButton::Middle,
                PointerButton::Extra1,
                PointerButton::Extra2,
            ]
            .into_iter()
            .any(|button| input.pointer.button_down(button))
            {
                return false;
            }
            let mut pressed = false;
            for event in &input.events {
                match event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        ..
                    } if !pressed && target.interact_rect.contains(*pos) => pressed = true,
                    Event::PointerButton { .. } | Event::PointerGone => return false,
                    _ => (),
                }
            }
            pressed
        })
}

pub(super) fn drag_pressed(ui: &mut eframe::egui::Ui, label: &str) -> bool {
    use eframe::egui::{Button, Sense};
    let target = ui.add(Button::new(label).sense(Sense::drag()));
    target.is_pointer_button_down_on() && owns_press(&target)
}

#[derive(Default)]
pub(super) struct Inbox {
    epoch: u64,
    lease_fence: u64,
    authenticated: bool,
    overflow: bool,
    events: VecDeque<Reply>,
    delivery: Arc<AtomicBool>,
}

struct Reply {
    event: Event,
    lease_fence: u64,
}

impl Inbox {
    pub(super) fn revoke_delivery(&self) {
        self.delivery.store(false, Ordering::Release);
    }

    pub(super) fn connection(&mut self, state: WorkerState) {
        match state {
            WorkerState::Listening
            | WorkerState::WaitingForPeer
            | WorkerState::PeerWaitExpired
            | WorkerState::Authenticated
            | WorkerState::Disconnected
            | WorkerState::Reconnecting
            | WorkerState::Stopped
            | WorkerState::Failed => {
                self.revoke_delivery();
                self.epoch = self.epoch.saturating_add(1);
                self.authenticated = state == WorkerState::Authenticated && self.epoch < u64::MAX;
                self.overflow = false;
                self.events.clear();
            }
            WorkerState::ProbePassed => (),
        }
    }

    pub(super) fn input(&mut self, state: WorkerInputState) {
        if state != WorkerInputState::ReceivingRemote {
            self.lease_fence = self.lease_fence.saturating_add(1);
        }
    }

    pub(super) fn publish(&mut self, event: Event) {
        if !self.authenticated || self.overflow {
            return;
        }
        if self.events.len() == EVENT_LIMIT {
            self.events.clear();
            self.revoke_delivery();
            self.overflow = true;
        } else {
            self.events.push_back(Reply {
                event,
                lease_fence: self.lease_fence,
            });
        }
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
    fn begin(&mut self) -> Option<u64> {
        self.events.clear();
        self.overflow = false;
        self.revoke_delivery();
        self.delivery = Arc::new(AtomicBool::new(self.authenticated));
        self.authenticated.then_some(self.epoch)
    }

    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
    fn take(&mut self, epoch: u64) -> Option<(u64, VecDeque<Reply>)> {
        (self.authenticated && self.epoch == epoch && !self.overflow && self.lease_fence < u64::MAX)
            .then(|| (self.lease_fence, std::mem::take(&mut self.events)))
    }
}

#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
mod native {
    use super::super::{
        data_access::Pin, native_drop_panel::HandoffRegion, App, SessionMode, WorkerSnapshot,
    };
    use super::Reply;
    use anyhow::{ensure, Context, Result};
    use peerglide_platform::display_layout::Layout;
    use peerglide_protocol::file_drop_ipc::{Command, EntryPoint, State};
    use std::{
        io::Write,
        net::SocketAddr,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };

    const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
    const LAYOUT_POLL: Duration = Duration::from_millis(500);

    pub(crate) struct EdgeCopy {
        name: Option<String>,
        layout: Layout,
        link: Link,
        session: Option<u32>,
        request: u32,
        sending: bool,
        ready: bool,
        dropped: bool,
        deferred: bool,
        source_lease: Option<u64>,
        source_released: bool,
        drop_sent: bool,
        target: Option<DeferredTarget>,
        expires: Instant,
    }

    impl EdgeCopy {
        pub(crate) fn begin(app: &mut App, sending: bool, name: Option<String>) -> Result<Self> {
            let layout = peerglide_platform::read_display_layout()?;
            let request = next_request(app)?;
            let worker = app.worker_state.clone().context("键鼠会话已结束")?;
            ensure!(same_worker(app, &worker) && app.connected);
            let epoch = worker
                .7
                .lock()
                .ok()
                .and_then(|mut inbox| inbox.begin())
                .context("未连接")?;
            let link = Link { worker, epoch };
            link.send(app, Command::Inspect)?;
            Ok(Self {
                name,
                layout,
                link,
                session: None,
                request,
                sending,
                ready: false,
                dropped: false,
                deferred: false,
                source_lease: None,
                source_released: false,
                drop_sent: false,
                target: None,
                expires: Instant::now() + REPLY_TIMEOUT,
            })
        }

        pub(crate) fn ready(&self) -> bool {
            self.ready && !self.dropped
        }

        pub(crate) fn deferred(&self) -> bool {
            self.deferred
        }

        pub(crate) fn source_committed(&self) -> bool {
            self.source_lease.is_some()
        }

        pub(crate) fn dragging_target(&self) -> bool {
            self.target
                .as_ref()
                .is_some_and(|target| target.delivery.is_some())
        }

        pub(crate) fn drop_file(&mut self, app: &mut App) -> Result<()> {
            ensure!(self.ready() && self.sending && Instant::now() < self.expires);
            self.dropped = true;
            self.send_drop(app)
        }

        fn send_drop(&mut self, app: &mut App) -> Result<()> {
            if self.drop_sent || !self.dropped || (self.deferred && !self.source_released) {
                return Ok(());
            }
            self.drop_sent = true;
            self.link.send(
                app,
                Command::Dropped {
                    session: self.session.context("未就绪")?,
                    request: self.request,
                },
            )
        }

        pub(crate) fn poll(
            &mut self,
            app: &mut App,
            pin: &Pin,
            source: Option<(&AtomicBool, &AtomicBool)>,
        ) -> Result<Option<[u8; 16]>> {
            ensure!(self.link.current(app) && Instant::now() < self.expires);
            let (fence, events) = self
                .link
                .worker
                .7
                .lock()
                .ok()
                .and_then(|mut inbox| inbox.take(self.link.epoch))
                .context("拖放会话已变化")?;
            for Reply { event, lease_fence } in events {
                if self.session.is_none() && event.state == State::Session {
                    // An inspection reply can arrive after the offer was withdrawn.
                    // Recheck only at admission: a committed drag may leave the strip.
                    pin.recheck(app)?;
                    if self.sending {
                        let (live, hovering) = source.context("边沿发送已取消")?;
                        ensure!(
                            live.load(Ordering::Acquire) && hovering.load(Ordering::Acquire),
                            "已离开边沿，拖放取消"
                        );
                    }
                    ensure!(Instant::now() < self.expires);
                    self.session = Some(event.session);
                    let command = if let Some(name) = self.name.take() {
                        ensure!(self.sending);
                        Command::NamedHover {
                            session: event.session,
                            request: self.request,
                            name,
                        }
                    } else {
                        Command::Hover {
                            session: event.session,
                            request: self.request,
                            sending: self.sending,
                        }
                    };
                    self.link.send(app, command)?;
                } else if Some(event.session) == self.session && event.request == self.request {
                    match (self.sending, event.state) {
                        (true, State::HoverReady) | (false, State::Armed) if !self.ready => {
                            self.ready = true;
                            let secs = if self.sending { 5 } else { 60 };
                            self.expires = Instant::now() + Duration::from_secs(secs);
                        }
                        (true, State::DeferredReady) if !self.ready => {
                            self.ready = true;
                            self.deferred = true;
                            self.expires = Instant::now() + Duration::from_secs(5);
                        }
                        (true, State::SourceCommitted)
                            if self.deferred && self.source_lease.is_none() =>
                        {
                            self.source_lease = Some(event.lease.context("没有拖放租约")?);
                        }
                        (true, State::SourceReleased)
                            if self.deferred
                                && self.source_lease.is_some()
                                && event.lease == self.source_lease
                                && !self.source_released =>
                        {
                            self.source_released = true;
                            self.send_drop(app)?;
                        }
                        (false, State::DeferredPending) if self.ready && self.target.is_none() => {
                            let id = event.copy_id.context("没有拖放编号")?;
                            ensure!(id != [0; 16]);
                            self.deferred = true;
                            let name = event.name.context("未收到文件名")?.0;
                            ensure!(crate::transport::drag_intent::deferred::valid_name(&name));
                            self.target = Some(DeferredTarget::new(id, name, Instant::now()));
                            self.expires = Instant::now() + Duration::from_secs(5);
                        }
                        (false, _) if self.target.is_some() => {
                            let target = self.target.as_mut().expect("target pending");
                            target.event(event, lease_fence, fence)?;
                        }
                        (false, State::CopyPending) if self.ready => {
                            let layout = peerglide_platform::read_display_layout()?;
                            ensure!(self.layout.same_configuration(&layout));
                            self.link.send(
                                app,
                                Command::ExpectCopy {
                                    session: event.session,
                                    request: event.request,
                                },
                            )?;
                            self.ready = false;
                            return Ok(event.copy_id);
                        }
                        (true, State::CopyReleased)
                            if self.ready
                                && self.drop_sent
                                && (!self.deferred || self.source_released) =>
                        {
                            self.ready = false;
                            return Ok(event.copy_id);
                        }
                        _ => anyhow::bail!("拖放已取消"),
                    }
                }
            }
            if let Some(target) = &mut self.target {
                let session = self.session.context("没有拖放会话")?;
                let request = self.request;
                let context = TargetContext {
                    link: &self.link,
                    layout: &self.layout,
                    session,
                    request,
                    expires: self.expires,
                };
                target.tick(app, context, fence)?;
                if target.copy_pending && target.native_accepted() {
                    let actual = peerglide_platform::read_display_layout()?;
                    ensure!(self.layout.same_configuration(&actual));
                    self.link
                        .send(app, Command::ExpectCopy { session, request })?;
                    self.ready = false;
                    return Ok(Some(target.file.id));
                }
            }
            Ok(None)
        }

        pub(crate) fn target_ui(&mut self, app: &mut App, ui: &mut eframe::egui::Ui) -> Result<()> {
            if let Some(target) = &mut self.target {
                let context = TargetContext {
                    link: &self.link,
                    layout: &self.layout,
                    session: self.session.context("没有拖放会话")?,
                    request: self.request,
                    expires: self.expires,
                };
                target.ui(app, ui, context)?;
            }
            Ok(())
        }

        pub(crate) fn take_delivery(&mut self) -> Option<DeferredDelivery> {
            self.target.as_mut()?.delivery.take()
        }

        pub(crate) fn cancel(self, app: &mut App) {
            if let Some(session) = self.session {
                let _ = self.link.send(
                    app,
                    Command::Cancel {
                        session,
                        request: self.request,
                    },
                );
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DeferredPhase {
        Preparing,
        Armed,
        Matched,
        AwaitingClaim,
        Claimed,
        Down,
        Dragging,
        Drop,
        Releasing,
        Released,
    }

    struct DeferredTarget {
        file: PromisedFile,
        phase: DeferredPhase,
        lease: Option<u64>,
        fence: u64,
        region: HandoffRegion,
        layout_poll: LayoutPoll,
        copy_pending: bool,
        delivery: Option<DeferredDelivery>,
    }

    struct TargetContext<'a> {
        link: &'a Link,
        layout: &'a Layout,
        session: u32,
        request: u32,
        expires: Instant,
    }

    impl DeferredTarget {
        fn new(id: [u8; 16], name: String, now: Instant) -> Self {
            Self {
                file: PromisedFile { name, id },
                phase: DeferredPhase::Preparing,
                lease: None,
                fence: 0,
                region: HandoffRegion::default(),
                layout_poll: LayoutPoll::new(now),
                copy_pending: false,
                delivery: None,
            }
        }

        fn event(
            &mut self,
            event: peerglide_protocol::file_drop_ipc::Event,
            fence: u64,
            current: u64,
        ) -> Result<()> {
            use DeferredPhase::*;
            if self.phase == Armed && event.state == State::Matched {
                self.lease = Some(event.lease.context("没有拖放租约")?);
                ensure!(fence == current);
                self.fence = fence;
                self.phase = Matched;
                return Ok(());
            }
            if self.phase == Released && event.state == State::CopyPending {
                ensure!(!self.copy_pending && event.copy_id == Some(self.file.id));
                self.copy_pending = true;
                return Ok(());
            }
            ensure!(event.lease == self.lease && self.lease.is_some() && fence == self.fence);
            self.phase = match (self.phase, event.state) {
                (AwaitingClaim, State::Claimed) => Claimed,
                (Claimed, State::TargetDown) => Down,
                (Dragging, State::TargetDrop) => Drop,
                (Releasing, State::TargetReleased) => {
                    self.delivery
                        .as_ref()
                        .context("没有原生拖放")?
                        .released
                        .store(true, Ordering::Release);
                    Released
                }
                _ => anyhow::bail!("跨机拖放已结束"),
            };
            Ok(())
        }

        fn tick(&mut self, app: &mut App, context: TargetContext<'_>, fence: u64) -> Result<()> {
            use DeferredPhase::*;
            let TargetContext {
                link,
                layout,
                session,
                request,
                ..
            } = context;
            self.layout_poll.check(layout, Instant::now())?;
            if let Some(delivery) = &self.delivery {
                ensure!(
                    delivery.guard.valid()
                        && delivery.pin.matches(app)
                        && delivery.drag.outcome().is_none(),
                    "目标应用已取消拖放"
                );
            }
            if self.lease.is_some() && self.phase != Released && self.phase != Releasing {
                ensure!(self.fence == fence, "拖放租约已失效");
            }
            let Some(lease) = self.lease else {
                return Ok(());
            };
            match self.phase {
                Matched => {
                    let entry = self.region.entry.context("目标拖放起点已变化")?;
                    let actual = peerglide_platform::read_display_layout()?;
                    ensure!(layout.same_configuration(&actual));
                    link.send(
                        app,
                        Command::PrepareTarget {
                            session,
                            request,
                            lease,
                            entry,
                        },
                    )?;
                    self.phase = AwaitingClaim;
                }
                Down if self.delivery.as_ref().is_some_and(|d| d.drag.started()) => {
                    link.send(
                        app,
                        Command::TargetStarted {
                            session,
                            request,
                            lease,
                        },
                    )?;
                    self.phase = Dragging;
                }
                Drop => {
                    let actual = peerglide_platform::read_display_layout()?;
                    ensure!(
                        layout.same_configuration(&actual)
                            && link.drop_current(session, request, self.fence)
                    );
                    link.send(
                        app,
                        Command::TargetDropReady {
                            session,
                            request,
                            lease,
                        },
                    )?;
                    self.phase = Releasing;
                }
                Releasing => ensure!(self.fence == fence, "没有对应的释放回执"),
                _ => (),
            }
            Ok(())
        }

        fn ui(
            &mut self,
            app: &mut App,
            ui: &mut eframe::egui::Ui,
            context: TargetContext<'_>,
        ) -> Result<()> {
            let TargetContext {
                link,
                layout,
                session,
                request,
                expires,
            } = context;
            if self.delivery.is_some() {
                return Ok(());
            }
            let was_preparing = self.phase == DeferredPhase::Preparing;
            let pressed = self.region.ui_state(
                app,
                ui,
                layout,
                !was_preparing,
                self.phase == DeferredPhase::Down,
                "跨机文件拖放起点",
            )?;
            if was_preparing && self.region.entry.is_some() {
                link.send(app, Command::PrepareCopy { session, request })?;
                self.phase = DeferredPhase::Armed;
            }
            if pressed {
                let inbox = link.worker.7.lock().ok().context("工作进程已退出")?;
                ensure!(
                    inbox.authenticated
                        && inbox.epoch == link.epoch
                        && inbox.lease_fence == self.fence
                );
                let guard = DeliveryGuard {
                    worker: link.worker.clone(),
                    live: inbox.delivery.clone(),
                    expires: expires + Duration::from_secs(60),
                };
                drop(inbox);
                let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let ticket = peerglide_platform::deferred_drop::DeferredDrop::new(
                    expires.saturating_duration_since(Instant::now()),
                    Duration::from_secs(60),
                    {
                        let guard = guard.clone();
                        let released = released.clone();
                        let fence = self.fence;
                        let epoch = link.epoch;
                        move |phase| {
                            guard.valid()
                                && match phase {
                                    0 | 1 => {
                                        !released.load(Ordering::Acquire)
                                            && guard.worker.7.lock().is_ok_and(|inbox| {
                                                inbox.authenticated
                                                    && inbox.epoch == epoch
                                                    && inbox.lease_fence == fence
                                            })
                                    }
                                    2 => released.load(Ordering::Acquire),
                                    4 => true,
                                    _ => false,
                                }
                        }
                    },
                )?;
                #[cfg(target_os = "macos")]
                let drag = DeferredDrag::start(
                    ticket.clone(),
                    &self.file.name,
                    self.region.press.take().context("没有对应的鼠标按下")?,
                )?;
                #[cfg(all(windows, target_env = "msvc"))]
                let drag = DeferredDrag::start(ticket.clone(), &self.file.name)?;
                self.delivery = Some(DeferredDelivery {
                    file: self.file.clone(),
                    pin: Pin::load(app)?.0,
                    link: link.clone(),
                    guard,
                    released,
                    ticket,
                    drag,
                    layout: Layout::new(layout.primary(), layout.displays().to_vec())
                        .map_err(|_| anyhow::anyhow!("显示器布局不可用"))?,
                    layout_poll: LayoutPoll::new(Instant::now()),
                    accepted: false,
                    submitted: false,
                });
            }
            Ok(())
        }

        fn native_accepted(&self) -> bool {
            self.phase == DeferredPhase::Released
                && self
                    .delivery
                    .as_ref()
                    .is_some_and(|delivery| delivery.ticket.native_accepted())
        }
    }

    #[cfg(target_os = "macos")]
    use peerglide_platform::macos_native_drop::DeferredDrag;
    #[cfg(all(windows, target_env = "msvc"))]
    use peerglide_platform::windows_native_drop::DeferredDrag;

    #[derive(Clone)]
    struct PromisedFile {
        name: String,
        id: [u8; 16],
    }

    impl PromisedFile {
        fn matches(&self, id: [u8; 16], name: &str) -> bool {
            self.id == id && self.name == name
        }
    }

    pub(crate) struct DeferredDelivery {
        file: PromisedFile,
        pin: Pin,
        link: Link,
        guard: DeliveryGuard,
        released: Arc<std::sync::atomic::AtomicBool>,
        ticket: peerglide_platform::deferred_drop::DeferredDrop,
        drag: DeferredDrag,
        layout: Layout,
        layout_poll: LayoutPoll,
        accepted: bool,
        submitted: bool,
    }

    impl DeferredDelivery {
        pub(crate) fn matches_offer(&self, id: [u8; 16], name: &str) -> bool {
            self.file.matches(id, name)
        }

        pub(crate) fn submitted(&self) -> bool {
            self.submitted
        }

        pub(crate) fn tick(
            &mut self,
            app: &App,
        ) -> Result<Option<peerglide_platform::deferred_drop::DeferredOutcome>> {
            ensure!(
                self.guard.valid() && self.link.current(app) && self.pin.matches(app),
                "拖放会话已变化"
            );
            self.layout_poll.check(&self.layout, Instant::now())?;
            Ok(self.drag.outcome())
        }

        pub(crate) fn approve(&mut self) -> Result<()> {
            ensure!(
                self.guard.valid()
                    && self.released.load(Ordering::Acquire)
                    && self.ticket.native_accepted()
                    && !self.accepted
                    && !self.submitted
            );
            self.accepted = true;
            Ok(())
        }

        pub(crate) fn submit(
            &mut self,
            pin: &Pin,
            file: crate::transport::file_transfer::ReceivedFile,
        ) -> Result<()> {
            ensure!(
                self.guard.valid()
                    && self.accepted
                    && !self.submitted
                    && self.released.load(Ordering::Acquire)
                    && self.ticket.native_accepted()
                    && *pin == self.pin
                    && pin.authenticates(file.drop_origin())
                    && self.matches_offer(file.drop_origin().transfer(), file.name())
            );
            self.submitted = true;
            let ticket = self.ticket.clone();
            let guard = self.guard.clone();
            std::thread::Builder::new()
                .name("linko-deferred-copy".into())
                .spawn(move || {
                    let result = (|| -> Result<()> {
                        let path = file.prepare_drop(|| {
                            if guard.valid() {
                                Ok(())
                            } else {
                                Err(std::io::ErrorKind::Interrupted.into())
                            }
                        })?;
                        ensure!(guard.valid());
                        #[cfg(all(windows, target_env = "msvc"))]
                        {
                            let mut reader = path.into_verified_reader();
                            ticket.complete(reader.size(), move |offset, output| {
                                ensure!(guard.valid());
                                reader.read_at(offset, output)?;
                                ensure!(guard.valid());
                                Ok(())
                            })
                        }
                        #[cfg(target_os = "macos")]
                        ticket.complete(move |destination, allowed| {
                            path.copy_to_drop_destination(destination, || {
                                if allowed() && guard.valid() {
                                    Ok(())
                                } else {
                                    Err(std::io::ErrorKind::Interrupted.into())
                                }
                            })
                        })
                    })();
                    if result.is_err() {
                        ticket.cancel();
                    }
                })?;
            Ok(())
        }
    }

    impl Drop for DeferredDelivery {
        fn drop(&mut self) {
            self.guard.live.store(false, Ordering::Release);
            self.ticket.cancel();
        }
    }

    pub(crate) struct LayoutPoll(Instant);

    impl LayoutPoll {
        pub(crate) fn new(now: Instant) -> Self {
            Self(now + LAYOUT_POLL)
        }

        pub(crate) fn check(&mut self, layout: &Layout, now: Instant) -> Result<()> {
            self.check_with(layout, now, peerglide_platform::read_display_layout)
        }

        fn check_with(
            &mut self,
            layout: &Layout,
            now: Instant,
            read: impl FnOnce() -> Result<Layout>,
        ) -> Result<()> {
            if now >= self.0 {
                let current = read().context("无法重新读取本机显示器")?;
                ensure!(layout.same_configuration(&current), "显示器布局已变化");
                self.0 = now + LAYOUT_POLL;
            }
            Ok(())
        }
    }

    #[derive(Clone)]
    pub(crate) struct Link {
        worker: Arc<WorkerSnapshot>,
        epoch: u64,
    }

    impl Link {
        pub(crate) fn snapshot(app: &App) -> Option<Self> {
            let worker = app.worker_state.clone()?;
            let epoch = worker.7.lock().ok()?.epoch;
            let link = Self { worker, epoch };
            link.current(app).then_some(link)
        }

        pub(crate) fn local(&self, app: &App) -> bool {
            app.input_state == Some(crate::WorkerInputState::Local)
                && super::super::file_edge_drop::native_session(app)
                && self.current(app)
        }

        fn current_pipe(&self, app: &App) -> bool {
            same_pipe(app, &self.worker)
                && self
                    .worker
                    .7
                    .lock()
                    .is_ok_and(|inbox| inbox.authenticated && inbox.epoch == self.epoch)
        }

        fn current(&self, app: &App) -> bool {
            self.current_pipe(app) && app.connected && app.stopping.is_none() && !app.input_terminal
        }

        fn drop_current(&self, session: u32, request: u32, fence: u64) -> bool {
            self.worker.7.lock().is_ok_and(|inbox| {
                inbox.lease_fence == fence
                    && inbox.epoch == self.epoch
                    && inbox.authenticated
                    && !inbox.overflow
                    && inbox.events.iter().all(|reply| {
                        reply.event.session != session || reply.event.request != request
                    })
            })
        }

        fn send(&self, app: &mut App, command: Command) -> Result<()> {
            let current = if matches!(command, Command::Cancel { .. }) {
                self.current_pipe(app)
            } else {
                self.current(app)
            };
            ensure!(current, "文件接棒会话已变化");
            let may_arm = !matches!(command, Command::Inspect);
            let line = command.line() + "\n";
            ensure!(line.len() <= 256, "文件接棒命令超出限制");
            let child = app.child.as_mut().context("工作进程已退出")?;
            let stdin = child.stdin.as_mut().context("工作进程控制通道不可用")?;
            if stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.flush())
                .is_err()
            {
                // A partial write may have registered the arm. Closing this
                // child's inherited pipe invokes its existing stop/cleanup.
                if may_arm {
                    child.stdin.take();
                }
                anyhow::bail!("无法发送文件接棒命令");
            }
            Ok(())
        }
    }

    fn same_worker(app: &App, worker: &Arc<WorkerSnapshot>) -> bool {
        same_pipe(app, worker) && !app.input_terminal && app.stopping.is_none()
    }

    fn same_pipe(app: &App, worker: &Arc<WorkerSnapshot>) -> bool {
        app.child.is_some()
            && app.active_mode == Some(SessionMode::Native)
            && !app.routed_active
            && app
                .worker_state
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, worker))
            && !worker.2.load(Ordering::Acquire)
            && !worker.3.load(Ordering::Acquire)
    }

    pub(crate) fn next_request(app: &mut App) -> Result<u32> {
        app.file_drop_sequence = app
            .file_drop_sequence
            .checked_add(1)
            .context("文件接棒请求已达上限")?;
        Ok(app.file_drop_sequence)
    }

    #[derive(Clone, Copy)]
    enum Direction {
        Receive(SocketAddr),
        Send(SocketAddr),
    }

    enum Phase {
        AwaitingWorker(Option<Arc<WorkerSnapshot>>),
        Inspecting(Link, Instant),
        Press(Link, u32),
        SourceCommitted(Link, u32, u64),
        SourceReleased,
        Registering(Link, u32, Instant),
        Armed(Link, u32),
        Matched(Link, u32, u64, u64),
        AwaitingClaim(Link, u32, u64, u64, Instant),
        Claimed(Link, u32, u64, u64),
        TargetDown(Link, u32, u64, u64),
        TargetDragging(Link, u32, u64, u64),
        TargetDrop(Link, u32, u64, u64),
        TargetReleasing(Link, u32, u64, u64),
        TargetReleased,
    }

    pub(crate) enum Status {
        WaitingForWorker,
        Confirming,
        Listening(u16),
        Matched,
        Press,
        SourceArmed,
        SourceCommitted,
        SourceReleased,
    }

    pub(crate) struct Reservation {
        proof: Option<String>,
        request: u32,
        direction: Direction,
        expires: Instant,
        phase: Phase,
    }

    // A successful mouse-up can precede a delayed native data request.
    // The worker reader invalidates this handle even during a modal OS drag.
    #[derive(Clone)]
    pub(crate) struct DeliveryGuard {
        worker: Arc<WorkerSnapshot>,
        live: Arc<std::sync::atomic::AtomicBool>,
        expires: Instant,
    }

    impl DeliveryGuard {
        pub(crate) fn valid(&self) -> bool {
            Instant::now() < self.expires
                && !self.worker.2.load(Ordering::Acquire)
                && !self.worker.3.load(Ordering::Acquire)
                && self.live.load(Ordering::Acquire)
        }
    }

    impl Reservation {
        pub(crate) fn delivery_guard(&self) -> Result<DeliveryGuard> {
            let Phase::TargetDown(link, _, _, fence) = &self.phase else {
                anyhow::bail!("没有当前文件接棒的鼠标按下");
            };
            let inbox = link.worker.7.lock().ok().context("工作进程已退出")?;
            ensure!(
                inbox.authenticated && inbox.epoch == link.epoch && inbox.lease_fence == *fence,
                "文件接棒会话已变化"
            );
            let guard = DeliveryGuard {
                worker: link.worker.clone(),
                live: inbox.delivery.clone(),
                expires: self.expires,
            };
            ensure!(guard.valid(), "文件接棒已失效");
            Ok(guard)
        }

        pub(crate) fn new(proof: String, request: u32, bind: SocketAddr, expires: Instant) -> Self {
            Self::with_direction(proof, request, Direction::Receive(bind), expires)
        }

        pub(crate) fn source(
            receipt: crate::transport::file_drop_link::SentReceipt,
            request: u32,
            target: SocketAddr,
            expires: Instant,
        ) -> Self {
            Self::source_proof(receipt.into_local_worker(), request, target, expires)
        }

        pub(crate) fn source_proof(
            proof: String,
            request: u32,
            target: SocketAddr,
            expires: Instant,
        ) -> Self {
            Self::with_direction(proof, request, Direction::Send(target), expires)
        }

        fn with_direction(
            proof: String,
            request: u32,
            direction: Direction,
            expires: Instant,
        ) -> Self {
            Self {
                proof: Some(proof),
                request,
                direction,
                expires,
                phase: Phase::AwaitingWorker(None),
            }
        }

        pub(crate) fn status(&self) -> Status {
            match self.phase {
                Phase::AwaitingWorker(_) => Status::WaitingForWorker,
                Phase::Inspecting(..)
                | Phase::Registering(..)
                | Phase::Matched(..)
                | Phase::AwaitingClaim(..) => Status::Confirming,
                Phase::Armed(..) => match self.direction {
                    Direction::Receive(bind) => Status::Listening(bind.port()),
                    Direction::Send(_) => Status::SourceArmed,
                },
                Phase::Claimed(..)
                | Phase::TargetDown(..)
                | Phase::TargetDragging(..)
                | Phase::TargetDrop(..)
                | Phase::TargetReleasing(..)
                | Phase::TargetReleased => Status::Matched,
                Phase::Press(..) => Status::Press,
                Phase::SourceCommitted(..) => Status::SourceCommitted,
                Phase::SourceReleased => Status::SourceReleased,
            }
        }

        pub(crate) fn press(&mut self, app: &mut App, pin: &Pin, now: Instant) -> Result<()> {
            let Phase::Press(link, session) = &self.phase else {
                anyhow::bail!("文件接棒尚未就绪");
            };
            let link = link.clone();
            let session = *session;
            self.register(app, pin, link, session, now)
        }

        fn register(
            &mut self,
            app: &mut App,
            pin: &Pin,
            link: Link,
            session: u32,
            now: Instant,
        ) -> Result<()> {
            pin.recheck(app)?;
            let lifetime_ms = u32::try_from(
                self.expires
                    .saturating_duration_since(Instant::now())
                    .as_millis(),
            )?;
            ensure!(lifetime_ms != 0, "文件接棒已过期");
            let proof = self.proof.take().context("文件接棒已经登记")?;
            let request = self.request;
            let command = match self.direction {
                Direction::Receive(bind) => Command::Arm {
                    session,
                    request,
                    bind,
                    lifetime_ms,
                    proof,
                },
                Direction::Send(target) => Command::Send {
                    session,
                    request,
                    target,
                    lifetime_ms,
                    proof,
                },
            };
            link.send(app, command)?;
            self.phase = Phase::Registering(link, session, now + REPLY_TIMEOUT);
            Ok(())
        }

        pub(crate) fn pending_lease(&self) -> Option<u64> {
            match self.phase {
                Phase::Matched(_, _, lease, _) => Some(lease),
                _ => None,
            }
        }

        pub(crate) fn confirm_ready(
            &mut self,
            app: &mut App,
            pin: &Pin,
            lease: u64,
            entry: EntryPoint,
            now: Instant,
        ) -> Result<()> {
            let Phase::Matched(link, session, matched, fence) = &self.phase else {
                anyhow::bail!("文件预约尚未匹配");
            };
            ensure!(lease == *matched && now < self.expires, "文件预约已变化");
            ensure!(
                link.worker
                    .7
                    .lock()
                    .is_ok_and(|inbox| inbox.lease_fence == *fence),
                "输入租约已结束"
            );
            pin.recheck(app)?;
            link.send(
                app,
                Command::PrepareTarget {
                    session: *session,
                    request: self.request,
                    lease,
                    entry,
                },
            )?;
            self.phase =
                Phase::AwaitingClaim(link.clone(), *session, lease, *fence, now + REPLY_TIMEOUT);
            Ok(())
        }

        pub(crate) fn target_position_frozen(&self) -> bool {
            matches!(
                self.phase,
                Phase::AwaitingClaim(..) | Phase::Claimed(..) | Phase::TargetDown(..)
            )
        }

        pub(crate) fn target_down(&self) -> bool {
            matches!(self.phase, Phase::TargetDown(..))
        }

        #[cfg(target_os = "macos")]
        pub(crate) fn target_drop(&self) -> bool {
            matches!(self.phase, Phase::TargetDrop(..))
        }

        pub(crate) fn target_released(&self) -> bool {
            matches!(self.phase, Phase::TargetReleased)
        }

        #[cfg(target_os = "macos")]
        pub(crate) fn target_started(&mut self, app: &mut App) -> Result<()> {
            let Phase::TargetDown(link, session, lease, fence) = &self.phase else {
                anyhow::bail!("没有当前文件接棒的鼠标按下");
            };
            link.send(
                app,
                Command::TargetStarted {
                    session: *session,
                    request: self.request,
                    lease: *lease,
                },
            )?;
            self.phase = Phase::TargetDragging(link.clone(), *session, *lease, *fence);
            Ok(())
        }

        #[cfg(target_os = "macos")]
        pub(crate) fn target_drop_ready(&mut self, app: &mut App) -> Result<()> {
            let Phase::TargetDrop(link, session, lease, fence) = &self.phase else {
                anyhow::bail!("没有当前文件接棒的正常释放");
            };
            ensure!(
                Instant::now() < self.expires && link.drop_current(*session, self.request, *fence),
                "文件拖放已结束"
            );
            link.send(
                app,
                Command::TargetDropReady {
                    session: *session,
                    request: self.request,
                    lease: *lease,
                },
            )?;
            self.phase = Phase::TargetReleasing(link.clone(), *session, *lease, *fence);
            Ok(())
        }

        pub(crate) fn tick(&mut self, app: &mut App, pin: &Pin, now: Instant) -> Result<()> {
            ensure!(now < self.expires, "文件接棒已过期");
            if let Phase::AwaitingWorker(bound) = &mut self.phase {
                if app.child.is_none() {
                    ensure!(bound.is_none(), "已准备的工作进程已退出");
                    return Ok(());
                }
                let worker = app
                    .worker_state
                    .as_ref()
                    .context("工作进程输出通道不可用")?;
                ensure!(same_worker(app, worker), "工作进程不是本次键鼠会话");
                let worker = bound.get_or_insert_with(|| worker.clone());
                ensure!(same_worker(app, worker), "文件接棒工作进程已变化");
                if !app.connected {
                    return Ok(());
                }
                let epoch = worker
                    .7
                    .lock()
                    .ok()
                    .and_then(|mut inbox| inbox.begin())
                    .context("键鼠工作进程尚未确认连接")?;
                let link = Link {
                    worker: worker.clone(),
                    epoch,
                };
                link.send(app, Command::Inspect)?;
                self.phase = Phase::Inspecting(link, now + REPLY_TIMEOUT);
                return Ok(());
            }

            let link = match &self.phase {
                Phase::SourceReleased | Phase::TargetReleased => return Ok(()),
                Phase::AwaitingWorker(_) => unreachable!("worker wait handled above"),
                Phase::Inspecting(link, _)
                | Phase::Press(link, _)
                | Phase::SourceCommitted(link, ..)
                | Phase::Registering(link, ..)
                | Phase::Armed(link, _)
                | Phase::Matched(link, ..)
                | Phase::AwaitingClaim(link, ..)
                | Phase::Claimed(link, ..)
                | Phase::TargetDown(link, ..)
                | Phase::TargetDragging(link, ..)
                | Phase::TargetDrop(link, ..)
                | Phase::TargetReleasing(link, ..) => link.clone(),
            };
            ensure!(link.current(app), "文件接棒会话已变化");
            let (lease_fence, events) = link
                .worker
                .7
                .lock()
                .ok()
                .and_then(|mut inbox| inbox.take(link.epoch))
                .context("文件接棒回执已失效")?;
            if let Phase::Matched(_, _, _, original_fence)
            | Phase::AwaitingClaim(_, _, _, original_fence, _)
            | Phase::Claimed(_, _, _, original_fence)
            | Phase::TargetDown(_, _, _, original_fence)
            | Phase::TargetDragging(_, _, _, original_fence)
            | Phase::TargetDrop(_, _, _, original_fence) = self.phase
            {
                ensure!(lease_fence == original_fence, "已匹配的输入租约已结束");
            }
            if let Phase::TargetReleasing(_, session, lease, fence) = self.phase {
                self.accept_target_release(session, lease, fence, lease_fence, &events)?;
                return Ok(());
            }
            for Reply {
                event,
                lease_fence: event_fence,
            } in events
            {
                match &self.phase {
                    Phase::Inspecting(_, _) if event.state == State::Session => {
                        if matches!(self.direction, Direction::Send(_)) {
                            self.phase = Phase::Press(link.clone(), event.session);
                        } else {
                            self.register(app, pin, link.clone(), event.session, now)?;
                        }
                    }
                    Phase::Registering(_, session, _)
                        if event.session == *session && event.request == self.request =>
                    {
                        let expected = match self.direction {
                            Direction::Receive(bind) => {
                                event.state == State::Armed && event.port == Some(bind.port())
                            }
                            Direction::Send(_) => event.state == State::SourceArmed,
                        };
                        ensure!(expected, "工作进程未确认文件接棒");
                        self.phase = Phase::Armed(link.clone(), *session);
                    }
                    Phase::Armed(_, session)
                        if event.session == *session && event.request == self.request =>
                    {
                        let lease = event.lease.context("接棒回执缺少输入租约")?;
                        self.phase = match self.direction {
                            Direction::Receive(_) => {
                                ensure!(
                                    event.state == State::Matched && event_fence == lease_fence,
                                    "接棒回执的输入租约已结束"
                                );
                                Phase::Matched(link.clone(), *session, lease, lease_fence)
                            }
                            Direction::Send(_) => {
                                ensure!(
                                    event.state == State::SourceCommitted,
                                    "文件接棒已撤销或被拒绝"
                                );
                                Phase::SourceCommitted(link.clone(), *session, lease)
                            }
                        };
                    }
                    Phase::SourceCommitted(_, session, lease)
                        if event.session == *session && event.request == self.request =>
                    {
                        ensure!(
                            event.state == State::SourceReleased && event.lease == Some(*lease),
                            "文件接棒已结束"
                        );
                        self.phase = Phase::SourceReleased;
                    }
                    Phase::AwaitingClaim(_, session, lease, _, _)
                        if event.session == *session && event.request == self.request =>
                    {
                        ensure!(
                            event.state == State::Claimed
                                && event.lease == Some(*lease)
                                && event_fence == lease_fence,
                            "文件接棒就绪确认已失效"
                        );
                        self.phase = Phase::Claimed(link.clone(), *session, *lease, lease_fence);
                    }
                    Phase::Claimed(_, session, lease, _)
                    | Phase::TargetDragging(_, session, lease, _)
                        if event.session == *session && event.request == self.request =>
                    {
                        ensure!(
                            event.lease == Some(*lease) && event_fence == lease_fence,
                            "文件拖放租约已失效"
                        );
                        self.phase = match (&self.phase, event.state) {
                            (Phase::Claimed(..), State::TargetDown) => {
                                Phase::TargetDown(link.clone(), *session, *lease, lease_fence)
                            }
                            (Phase::TargetDragging(..), State::TargetDrop) => {
                                Phase::TargetDrop(link.clone(), *session, *lease, lease_fence)
                            }
                            _ => anyhow::bail!("文件拖放回执顺序无效"),
                        };
                    }
                    Phase::TargetDown(_, session, lease, _)
                    | Phase::TargetDrop(_, session, lease, _)
                        if event.session == *session && event.request == self.request =>
                    {
                        ensure!(event.lease == Some(*lease), "文件拖放租约已失效");
                        anyhow::bail!("文件拖放已结束");
                    }
                    _ => (),
                }
            }
            if let Phase::Inspecting(_, deadline)
            | Phase::Registering(_, _, deadline)
            | Phase::AwaitingClaim(_, _, _, _, deadline) = self.phase
            {
                ensure!(now < deadline, "未收到工作进程的接棒确认");
            }
            Ok(())
        }

        fn accept_target_release(
            &mut self,
            session: u32,
            lease: u64,
            fence: u64,
            current_fence: u64,
            events: &std::collections::VecDeque<Reply>,
        ) -> Result<()> {
            if let Some(reply) = events
                .iter()
                .find(|reply| reply.event.session == session && reply.event.request == self.request)
            {
                ensure!(
                    reply.event.state == State::TargetReleased
                        && reply.event.lease == Some(lease)
                        && reply.lease_fence == fence,
                    "文件释放未确认"
                );
                self.phase = Phase::TargetReleased;
            } else {
                ensure!(current_fence == fence, "输入租约已结束");
            }
            Ok(())
        }

        pub(crate) fn cancel(self, app: &mut App) {
            if let Phase::Registering(link, session, _)
            | Phase::Armed(link, session)
            | Phase::SourceCommitted(link, session, _)
            | Phase::Matched(link, session, _, _)
            | Phase::AwaitingClaim(link, session, _, _, _)
            | Phase::Claimed(link, session, _, _)
            | Phase::TargetDown(link, session, _, _)
            | Phase::TargetDragging(link, session, _, _)
            | Phase::TargetDrop(link, session, _, _)
            | Phase::TargetReleasing(link, session, _, _) = self.phase
            {
                let _ = link.send(
                    app,
                    Command::Cancel {
                        session,
                        request: self.request,
                    },
                );
            }
        }
    }

    pub(crate) struct NativeDelivery {
        signal: Arc<std::sync::atomic::AtomicU8>,
        started: std::sync::mpsc::SyncSender<()>,
        owner: Option<std::thread::JoinHandle<Option<std::process::ChildStdin>>>,
        guard: DeliveryGuard,
    }

    impl NativeDelivery {
        pub(crate) fn open(
            reservation: &Reservation,
            app: &mut App,
            layout: &Layout,
        ) -> Result<Self> {
            Self::open_with_layout(
                reservation,
                app,
                layout,
                peerglide_platform::read_display_layout,
            )
        }

        fn open_with_layout(
            reservation: &Reservation,
            app: &mut App,
            layout: &Layout,
            read: impl Fn() -> Result<Layout> + Send + Sync + 'static,
        ) -> Result<Self> {
            let primary = layout.primary();
            let displays = layout.displays().to_vec();
            let read = Arc::new(read);
            // The native callback must never enumerate displays. Bound both
            // reads so a stalled display server cannot hold the control pipe.
            let verify_layout = move || -> Result<()> {
                let read = read.clone();
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                std::thread::Builder::new()
                    .name("linko-drop-layout".into())
                    .spawn(move || {
                        let _ = tx.send(read());
                    })?;
                let actual = rx.recv_timeout(Duration::from_millis(250))??;
                ensure!(
                    actual.primary() == primary && actual.displays() == displays,
                    "拖放布局已变化"
                );
                Ok(())
            };
            let Phase::TargetDown(link, session, lease, fence) = &reservation.phase else {
                anyhow::bail!("没有当前文件接棒的鼠标按下");
            };
            ensure!(link.current(app), "文件接棒会话已变化");
            let guard = reservation.delivery_guard()?;
            let permit = guard.clone();
            let (link, session, lease, fence) = (link.clone(), *session, *lease, *fence);
            let mut reservation = Reservation {
                proof: None,
                request: reservation.request,
                direction: reservation.direction,
                expires: reservation.expires,
                phase: Phase::TargetDown(link.clone(), session, lease, fence),
            };
            let pipe = app
                .child
                .as_mut()
                .and_then(|child| child.stdin.take())
                .context("工作进程控制通道不可用")?;
            let signal = Arc::new(std::sync::atomic::AtomicU8::new(0));
            let shared = signal.clone();
            let (started, start) = std::sync::mpsc::sync_channel(1);
            let owner = std::thread::Builder::new()
                .name("linko-native-drop-control".into())
                .spawn(move || {
                    let mut pipe = pipe;
                    let mut send = |command: Command| -> Result<()> {
                        writeln!(pipe, "{}", command.line())?;
                        pipe.flush()?;
                        Ok(())
                    };
                    let result = (|| -> Result<()> {
                        start.recv_timeout(Duration::from_millis(600))?;
                        ensure!(
                            shared.load(Ordering::Acquire) == 0 && permit.valid(),
                            "拖放已取消"
                        );
                        send(Command::TargetStarted {
                            session,
                            request: reservation.request,
                            lease,
                        })?;
                        reservation.phase =
                            Phase::TargetDragging(link.clone(), session, lease, fence);
                        while shared.load(Ordering::Acquire) == 0
                            && Instant::now() < reservation.expires
                        {
                            let (current, events) = link
                                .worker
                                .7
                                .lock()
                                .ok()
                                .and_then(|mut inbox| inbox.take(link.epoch))
                                .context("工作进程已退出")?;
                            ensure!(
                                !link.worker.2.load(Ordering::Acquire)
                                    && !link.worker.3.load(Ordering::Acquire),
                                "工作进程已退出"
                            );
                            if matches!(reservation.phase, Phase::TargetReleasing(..)) {
                                reservation.accept_target_release(
                                    session, lease, fence, current, &events,
                                )?;
                                if reservation.target_released() {
                                    verify_layout()?;
                                    ensure!(permit.valid(), "拖放已取消");
                                    shared
                                        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                                        .ok();
                                    return Ok(());
                                }
                            } else {
                                ensure!(current == fence, "输入租约已结束");
                                let request = reservation.request;
                                let mut matching = events.iter().filter(|reply| {
                                    reply.event.session == session && reply.event.request == request
                                });
                                if let Some(reply) = matching.next() {
                                    ensure!(
                                        matching.next().is_none()
                                            && reply.event.state == State::TargetDrop
                                            && reply.event.lease == Some(lease)
                                            && reply.lease_fence == fence,
                                        "文件拖放已结束"
                                    );
                                    reservation.phase =
                                        Phase::TargetDrop(link.clone(), session, lease, fence);
                                    verify_layout()?;
                                    ensure!(
                                        permit.valid()
                                            && shared.load(Ordering::Acquire) == 0
                                            && link.drop_current(session, request, fence),
                                        "拖放布局或输入租约已变化"
                                    );
                                    send(Command::TargetDropReady {
                                        session,
                                        request: reservation.request,
                                        lease,
                                    })?;
                                    reservation.phase =
                                        Phase::TargetReleasing(link.clone(), session, lease, fence);
                                }
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        anyhow::bail!("文件拖放已结束");
                    })();
                    if result.is_err() {
                        permit.live.store(false, Ordering::Release);
                        shared.store(2, Ordering::Release);
                        if send(Command::Cancel {
                            session,
                            request: reservation.request,
                        })
                        .is_err()
                        {
                            return None;
                        }
                    }
                    Some(pipe)
                })?;
            Ok(Self {
                signal,
                started,
                owner: Some(owner),
                guard,
            })
        }

        pub(crate) fn native_check(&self, phase: u8) -> bool {
            if !self.guard.valid() {
                return false;
            }
            match phase {
                0 => self.started.try_send(()).is_ok(),
                1 => self.signal.load(Ordering::Acquire) != 2,
                2 => wait_release(&self.signal) && self.guard.valid(),
                _ => false,
            }
        }

        #[cfg(target_os = "macos")]
        pub(crate) fn content_gate(&self) -> impl Fn() -> bool + Send + Sync + 'static {
            let signal = self.signal.clone();
            let guard = self.guard.clone();
            move || guard.valid() && wait_release(&signal) && guard.valid()
        }

        fn cancel_wait(&self) {
            self.guard.live.store(false, Ordering::Release);
            let _ = self
                .signal
                .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire);
            let _ = self.started.try_send(());
        }

        pub(crate) fn finish(mut self, app: &mut App) {
            self.cancel_wait();
            let pipe = self
                .owner
                .take()
                .and_then(|owner| owner.join().ok())
                .flatten();
            if app
                .worker_state
                .as_ref()
                .is_some_and(|worker| Arc::ptr_eq(worker, &self.guard.worker))
            {
                if let Some(child) = app.child.as_mut().filter(|child| child.stdin.is_none()) {
                    child.stdin = pipe;
                }
            }
        }
    }

    impl Drop for NativeDelivery {
        fn drop(&mut self) {
            if self.owner.is_some() {
                self.cancel_wait();
            }
        }
    }

    fn wait_release(signal: &std::sync::atomic::AtomicU8) -> bool {
        // The OS can observe Up before the control owner parses stdout.
        let deadline = Instant::now() + Duration::from_millis(250);
        while signal.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        signal.load(Ordering::Acquire) == 1
    }

    #[cfg(test)]
    mod tests {
        use super::super::{Event, WorkerInputState, WorkerState};
        use super::*;
        use crate::Identity;
        use std::{
            io::BufRead,
            process::{Command as ProcessCommand, Stdio},
        };

        #[test]
        fn a_renamed_or_replayed_offer_cannot_fulfil_a_promise() {
            let file = PromisedFile {
                name: "报告 😀.tar.gz".into(),
                id: [7; 16],
            };
            assert!(file.matches([7; 16], "报告 😀.tar.gz"));
            assert!(!file.matches([8; 16], "报告 😀.tar.gz"));
            assert!(!file.matches([7; 16], "报告 😀.tar.GZ"));
            assert!(!file.matches([7; 16], "报告 😀.tar.gz.exe"));
            assert!(!file.matches([7; 16], "报告 😀"));
        }

        #[test]
        fn deferred_copy_requires_the_original_release_and_correlation() -> Result<()> {
            let id = [1; 16];
            let mut target = DeferredTarget::new(id, "报告 😀.tar.gz".into(), Instant::now());
            let mut pending = Event::new(1, 2, State::CopyPending, None);
            pending.copy_id = Some(id);
            assert!(target.event(pending.clone(), 0, 0).is_err());
            target.phase = DeferredPhase::Armed;
            target.event(Event::new(1, 2, State::Matched, Some(7)), 1, 1)?;
            target.phase = DeferredPhase::Releasing;
            assert!(target
                .event(Event::new(1, 2, State::TargetReleased, Some(8)), 1, 1)
                .is_err());
            assert!(target
                .event(Event::new(1, 2, State::TargetReleased, Some(7)), 2, 2)
                .is_err());
            assert!(target.event(pending.clone(), 1, 2).is_err());
            assert!(!target.copy_pending);
            target.phase = DeferredPhase::Released;
            pending.copy_id = Some([2; 16]);
            assert!(target.event(pending.clone(), 1, 2).is_err());
            pending.copy_id = Some(id);
            target.event(pending.clone(), 1, 2)?;
            assert!(target.copy_pending && !target.native_accepted());
            assert!(target.event(pending, 1, 2).is_err());
            Ok(())
        }

        #[test]
        fn echo_private_commands() -> Result<()> {
            if std::env::var_os("LINKO_GUI_FILE_DROP_PIPE_TEST").is_some() {
                for line in std::io::stdin().lock().lines() {
                    println!("fixture {}", line?);
                }
            }
            Ok(())
        }

        #[test]
        fn pending_content_is_bound_to_one_live_worker_and_deadline() {
            let worker = Arc::new(WorkerSnapshot::default());
            let mut inbox = worker.7.lock().unwrap();
            inbox.connection(WorkerState::Authenticated);
            inbox.begin().unwrap();
            let guard = DeliveryGuard {
                worker: worker.clone(),
                live: inbox.delivery.clone(),
                expires: Instant::now() + Duration::from_secs(60),
            };
            inbox.input(WorkerInputState::Local);
            assert!(guard.valid());
            let mut expired = guard.clone();
            expired.expires = Instant::now();
            assert!(!expired.valid());
            inbox.connection(WorkerState::Disconnected);
            inbox.connection(WorkerState::Authenticated);
            inbox.begin().unwrap();
            assert!(!guard.valid());
            let current = DeliveryGuard {
                live: inbox.delivery.clone(),
                ..guard
            };
            assert!(current.valid());
            worker.2.store(true, Ordering::Release);
            assert!(!current.valid());
        }

        #[test]
        fn approval_writes_one_current_arm_and_cancels_only_that_request() -> Result<()> {
            exercise_approval(None)
        }

        enum DropFault {
            Scale,
            ScaleAfterReady,
            Disconnect,
            Cancelled,
            Unavailable,
        }

        #[test]
        fn layout_change_between_drop_ready_and_release_blocks_delivery() -> Result<()> {
            exercise_approval(Some(DropFault::ScaleAfterReady))
        }

        #[test]
        fn changed_drop_context_cancels_before_the_native_release_receipt() -> Result<()> {
            for fault in [
                DropFault::Scale,
                DropFault::Disconnect,
                DropFault::Cancelled,
                DropFault::Unavailable,
            ] {
                exercise_approval(Some(fault))?;
            }
            Ok(())
        }

        fn wait_drop_ready(app: &mut App) -> Result<String> {
            // The fake peer cannot issue the matching release until it
            // observes the local drop-ready command. Keep the fixture
            // deterministic by waiting for the actual inherited pipe.
            let child = app.child.as_mut().unwrap();
            let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
            let (send, received) = std::sync::mpsc::sync_channel(1);
            let reader = std::thread::spawn(move || {
                let mut consumed = String::new();
                let mut line = String::new();
                while stdout.read_line(&mut line).is_ok_and(|bytes| bytes != 0) {
                    consumed.push_str(&line);
                    if line.contains("fixture fd target-drop-ready 3 5 9") {
                        let _ = send.send(consumed);
                        break;
                    }
                    line.clear();
                }
                stdout
            });
            let commands = received.recv_timeout(Duration::from_secs(5))?;
            child.stdout = Some(reader.join().unwrap().into_inner());
            Ok(commands)
        }

        fn drag_fixture() -> Result<(crate::tests::Fixture, App, Pin, Arc<WorkerSnapshot>)> {
            let fixture = crate::tests::Fixture::new()?;
            let mut app = App::load(fixture.path.clone());
            Identity::create(&app.identity_dir())?;
            let peer = Identity::generate()?;
            std::fs::write(app.dir.join("trusted-peer.crt.der"), &peer.certificate)?;
            app.config.fingerprint = Some(peer.fingerprint());
            let (pin, _, _) = Pin::load(&app)?;
            app.child = Some(
                ProcessCommand::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "file_drop_reservation::native::tests::echo_private_commands",
                        "--nocapture",
                    ])
                    .env("LINKO_GUI_FILE_DROP_PIPE_TEST", "1")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()?,
            );
            app.active_mode = Some(SessionMode::Native);
            app.connected = true;
            let worker = Arc::new(WorkerSnapshot::default());
            worker
                .7
                .lock()
                .unwrap()
                .connection(WorkerState::Authenticated);
            app.worker_state = Some(worker.clone());
            Ok((fixture, app, pin, worker))
        }

        #[test]
        fn delayed_inspection_cannot_disclose_a_withdrawn_basename() -> Result<()> {
            let (fixture, mut app, pin, worker) = drag_fixture()?;
            for (live, over, revoked) in [
                (true, true, false),
                (true, false, false),
                (false, true, false),
                (true, true, true),
            ] {
                let mut ticket = EdgeCopy::begin(&mut app, true, Some("sample.tar.gz".into()))?;
                worker
                    .7
                    .lock()
                    .unwrap()
                    .publish(Event::new(3, 0, State::Session, None));
                if revoked {
                    std::fs::remove_file(app.dir.join("trusted-peer.crt.der"))?;
                }
                let active = AtomicBool::new(live);
                let hovering = AtomicBool::new(over);
                let result = ticket.poll(&mut app, &pin, Some((&active, &hovering)));
                assert_eq!(result.is_ok(), live && over && !revoked);
                ticket.cancel(&mut app);
            }
            let output = app.child.take().unwrap().wait_with_output()?;
            assert!(output.status.success());
            let commands = String::from_utf8(output.stdout)?;
            assert_eq!(commands.matches("fixture fd inspect").count(), 4);
            assert_eq!(commands.matches("fixture fd named ").count(), 1);
            assert_eq!(commands.matches("sample.tar.gz").count(), 1);
            drop(app);
            fixture.close()
        }

        fn exercise_approval(fault: Option<DropFault>) -> Result<()> {
            let (fixture, mut app, pin, worker) = drag_fixture()?;

            let now = Instant::now();
            let mut reservation = Reservation::new(
                "ab".repeat(80),
                5,
                "127.0.0.1:24872".parse()?,
                now + Duration::from_secs(60),
            );
            reservation.tick(&mut app, &pin, now)?;
            assert!(matches!(reservation.status(), Status::Confirming));
            worker
                .7
                .lock()
                .unwrap()
                .publish(Event::new(3, 0, State::Session, None));
            reservation.tick(&mut app, &pin, now)?;
            worker.7.lock().unwrap().publish(Event::armed(2, 5, 24872));
            reservation.tick(&mut app, &pin, now)?;
            assert!(matches!(reservation.status(), Status::Confirming));
            worker.7.lock().unwrap().publish(Event::armed(3, 5, 24872));
            worker
                .7
                .lock()
                .unwrap()
                .publish(Event::new(3, 5, State::Matched, Some(9)));
            reservation.tick(&mut app, &pin, now)?;
            assert_eq!(reservation.pending_lease(), Some(9));
            let entry = EntryPoint::new(0.5, 0.5).unwrap();
            assert!(reservation
                .confirm_ready(&mut app, &pin, 8, entry, now)
                .is_err());
            reservation.confirm_ready(&mut app, &pin, 9, entry, now)?;
            assert!(reservation
                .confirm_ready(&mut app, &pin, 9, entry, now)
                .is_err());
            worker
                .7
                .lock()
                .unwrap()
                .publish(Event::new(3, 5, State::Claimed, Some(9)));
            reservation.tick(&mut app, &pin, now)?;
            assert!(matches!(reservation.status(), Status::Matched));
            worker
                .7
                .lock()
                .unwrap()
                .publish(Event::new(3, 5, State::TargetDown, Some(9)));
            reservation.tick(&mut app, &pin, now)?;
            assert!(reservation.target_down());
            let delayed_read = reservation.delivery_guard()?;
            assert!(delayed_read.valid());

            if let Some(fault) = fault {
                use peerglide_platform::display_layout::{Bounds, Display, DisplayId, Rotation};
                let screen = Display {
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
                let observer = worker.clone();
                let (queried, query) = std::sync::mpsc::channel();
                let late = matches!(fault, DropFault::ScaleAfterReady);
                let ready = std::sync::atomic::AtomicBool::new(false);
                let read = move || {
                    queried.send(())?;
                    let mut current = screen;
                    match fault {
                        DropFault::Scale => current.scale = 2.0,
                        DropFault::ScaleAfterReady => {
                            if ready.swap(true, Ordering::AcqRel) {
                                current.scale = 2.0;
                            }
                        }
                        DropFault::Disconnect => {
                            let mut inbox = observer.7.lock().unwrap();
                            inbox.connection(WorkerState::Disconnected);
                            inbox.connection(WorkerState::Authenticated);
                        }
                        DropFault::Cancelled => {
                            observer.7.lock().unwrap().publish(Event::new(
                                3,
                                5,
                                State::Cancelled,
                                None,
                            ));
                        }
                        DropFault::Unavailable => anyhow::bail!("no display"),
                    }
                    Ok(Layout::new(current.id, vec![current]).unwrap())
                };
                let delivery =
                    NativeDelivery::open_with_layout(&reservation, &mut app, &layout, read)?;
                assert!(delivery.native_check(0));
                worker
                    .7
                    .lock()
                    .unwrap()
                    .publish(Event::new(3, 5, State::TargetDrop, Some(9)));
                query.recv_timeout(Duration::from_secs(5))?;
                let mut prefix = String::new();
                if late {
                    prefix = wait_drop_ready(&mut app)?;
                    assert_eq!(delivery.signal.load(Ordering::Acquire), 0);
                    let mut inbox = worker.7.lock().unwrap();
                    inbox.publish(Event::new(3, 5, State::TargetReleased, Some(9)));
                    inbox.input(WorkerInputState::Local);
                }
                let until = Instant::now() + Duration::from_secs(5);
                while delivery.signal.load(Ordering::Acquire) == 0 && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert_eq!(delivery.signal.load(Ordering::Acquire), 2);
                assert!(!delivery.native_check(2));
                assert!(!delayed_read.valid());
                delivery.finish(&mut app);
                let output = app.child.take().unwrap().wait_with_output()?;
                assert!(output.status.success());
                let commands = prefix + &String::from_utf8(output.stdout)?;
                assert_eq!(
                    commands.matches("fixture fd target-started 3 5 9").count(),
                    1
                );
                assert_eq!(
                    commands.matches("fixture fd target-drop-ready").count(),
                    usize::from(late)
                );
                assert_eq!(commands.matches("fixture fd cancel 3 5").count(), 1);
                drop(app);
                return fixture.close();
            }

            #[cfg(target_os = "macos")]
            {
                reservation.target_started(&mut app)?;
                worker
                    .7
                    .lock()
                    .unwrap()
                    .publish(Event::new(3, 5, State::TargetDrop, Some(9)));
                reservation.tick(&mut app, &pin, now)?;
                assert!(reservation.target_drop());
                reservation.target_drop_ready(&mut app)?;
                assert!(!reservation.target_released());
                let mut inbox = worker.7.lock().unwrap();
                inbox.publish(Event::new(3, 5, State::TargetReleased, Some(9)));
                inbox.input(WorkerInputState::Local);
                drop(inbox);
                reservation.tick(&mut app, &pin, now)?;
                assert!(reservation.target_released());
                assert!(delayed_read.valid());
                let mut inbox = worker.7.lock().unwrap();
                inbox.connection(WorkerState::Disconnected);
                inbox.connection(WorkerState::Authenticated);
                assert!(!delayed_read.valid());
            }
            #[cfg(all(windows, target_env = "msvc"))]
            let commands = {
                let layout = peerglide_platform::read_display_layout()?;
                let delivery = NativeDelivery::open(&reservation, &mut app, &layout)?;
                assert!(delivery.native_check(0));
                worker
                    .7
                    .lock()
                    .unwrap()
                    .publish(Event::new(3, 5, State::TargetDrop, Some(9)));
                let commands = wait_drop_ready(&mut app)?;
                assert_eq!(delivery.signal.load(Ordering::Acquire), 0);
                let mut inbox = worker.7.lock().unwrap();
                inbox.publish(Event::new(3, 5, State::TargetReleased, Some(9)));
                inbox.input(WorkerInputState::Local);
                drop(inbox);
                assert!(delivery.native_check(2));
                let mut inbox = worker.7.lock().unwrap();
                inbox.connection(WorkerState::Disconnected);
                inbox.connection(WorkerState::Authenticated);
                drop(inbox);
                assert!(
                    !delivery.native_check(2),
                    "old drop release survived reconnection"
                );
                delivery.finish(&mut app);
                commands
            };
            #[cfg(target_os = "macos")]
            reservation.cancel(&mut app);

            let child = app.child.take().unwrap();
            let output = child.wait_with_output()?;
            assert!(output.status.success());
            #[cfg(target_os = "macos")]
            let commands = String::from_utf8(output.stdout)?;
            assert_eq!(commands.matches("fixture fd inspect").count(), 1);
            assert_eq!(commands.matches("fixture fd arm 3 5 ").count(), 1);
            assert_eq!(
                commands
                    .matches("fixture fd prepare-target 3 5 9 500000 500000")
                    .count(),
                1
            );
            assert_eq!(
                commands.matches("fixture fd prepare-target 3 5 8").count(),
                0
            );
            assert_eq!(
                commands.matches("fixture fd target-started 3 5 9").count(),
                1
            );
            assert_eq!(
                commands
                    .matches("fixture fd target-drop-ready 3 5 9")
                    .count(),
                1
            );
            assert_eq!(commands.matches("fixture fd cancel 3 5").count(), 0);
            drop(app);
            fixture.close()
        }

        #[test]
        fn drag_layout_poll_rejects_stale_and_unavailable_screens() -> Result<()> {
            let layout = peerglide_platform::read_display_layout()?;
            let now = Instant::now();
            let mut poll = LayoutPoll::new(now);
            poll.check_with(&layout, now, || panic!("early enumeration"))?;
            let due = now + LAYOUT_POLL;
            poll.check(&layout, due)?;
            poll.check_with(&layout, due, || panic!("repeated enumeration"))?;
            let next = due + LAYOUT_POLL;
            let mut displays = layout.displays().to_vec();
            displays[0].scale += 0.25;
            let changed = Layout::new(layout.primary(), displays).unwrap();
            assert!(poll.check_with(&layout, next, || Ok(changed)).is_err());
            assert!(poll
                .check_with(&layout, next, || anyhow::bail!("unavailable"))
                .is_err());
            Ok(())
        }

        #[test]
        fn source_pipe_waits_for_an_explicit_press_and_accepts_only_the_matching_release(
        ) -> Result<()> {
            let fixture = crate::tests::Fixture::new()?;
            let mut app = App::load(fixture.path.clone());
            Identity::create(&app.identity_dir())?;
            let peer = Identity::generate()?;
            std::fs::write(app.dir.join("trusted-peer.crt.der"), &peer.certificate)?;
            app.config.fingerprint = Some(peer.fingerprint());
            let (pin, _, _) = Pin::load(&app)?;
            app.child = Some(
                ProcessCommand::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "file_drop_reservation::native::tests::echo_private_commands",
                        "--nocapture",
                    ])
                    .env("LINKO_GUI_FILE_DROP_PIPE_TEST", "1")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()?,
            );
            app.active_mode = Some(SessionMode::Native);
            app.connected = true;
            let worker = Arc::new(WorkerSnapshot::default());
            worker
                .7
                .lock()
                .unwrap()
                .connection(WorkerState::Authenticated);
            app.worker_state = Some(worker.clone());
            let now = Instant::now();
            assert_eq!(next_request(&mut app)?, 1);
            let request = next_request(&mut app)?;
            let mut reservation = Reservation::with_direction(
                "ab".repeat(80),
                request,
                Direction::Send("127.0.0.1:24873".parse()?),
                now + Duration::from_secs(60),
            );
            assert!(reservation.press(&mut app, &pin, now).is_err());
            reservation.tick(&mut app, &pin, now)?;
            worker
                .7
                .lock()
                .unwrap()
                .publish(Event::new(3, 0, State::Session, None));
            reservation.tick(&mut app, &pin, now)?;
            assert!(matches!(reservation.status(), Status::Press));
            reservation.press(&mut app, &pin, now)?;
            assert!(reservation.press(&mut app, &pin, now).is_err());
            for event in [
                Event::new(4, request, State::SourceArmed, None),
                Event::new(3, request, State::SourceArmed, None),
                Event::new(3, request, State::SourceCommitted, Some(9)),
                Event::new(4, request, State::SourceReleased, Some(9)),
            ] {
                worker.7.lock().unwrap().publish(event);
            }
            reservation.tick(&mut app, &pin, now)?;
            assert!(matches!(reservation.status(), Status::SourceCommitted));
            worker.7.lock().unwrap().publish(Event::new(
                3,
                request,
                State::SourceReleased,
                Some(9),
            ));
            reservation.tick(&mut app, &pin, now)?;
            assert!(matches!(reservation.status(), Status::SourceReleased));
            reservation.cancel(&mut app);

            let child = app.child.take().unwrap();
            let output = child.wait_with_output()?;
            assert!(output.status.success());
            let commands = String::from_utf8(output.stdout)?;
            assert_eq!(commands.matches("fixture fd inspect").count(), 1);
            assert_eq!(commands.matches("fixture fd send 3 2 ").count(), 1);
            assert!(!commands.contains("fixture fd cancel"));
            drop(app);
            fixture.close()
        }
    }
}

#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
pub(super) use native::NativeDelivery;
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
pub(super) use native::{
    next_request, DeferredDelivery, EdgeCopy, LayoutPoll, Link, Reservation, Status,
};

#[cfg(test)]
mod tests {
    use super::*;
    use peerglide_protocol::file_drop_ipc::State;

    #[test]
    fn drag_requires_one_live_primary_press_inside_the_original_region() {
        use eframe::egui::{self, Event, PointerButton};

        let ctx = egui::Context::default();
        let frame = |events, focused| {
            let mut started = false;
            let mut area = egui::Rect::NOTHING;
            let raw = egui::RawInput {
                focused,
                events,
                ..Default::default()
            };
            ctx.run_ui(raw, |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    started = drag_pressed(ui, "Copy");
                    area = ui.min_rect();
                });
            })
            .drop_without_applying_deltas();
            (started, area.min + egui::vec2(8.0, 8.0))
        };
        let (_, inside) = frame(vec![], true);
        let outside = inside + egui::vec2(140.0, 0.0);
        let button = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Default::default(),
        };
        let press = |pos| button(pos, PointerButton::Primary, true);
        let up = button(inside, PointerButton::Primary, false);
        let moved = Event::PointerMoved(inside);
        assert!(!frame(vec![press(outside), moved.clone()], true).0);
        frame(vec![up.clone()], true);
        assert!(!frame(vec![press(inside), up.clone()], true).0);
        let other = button(inside, PointerButton::Secondary, true);
        assert!(!frame(vec![press(inside), other], true).0);
        let other_up = button(inside, PointerButton::Secondary, false);
        frame(vec![up.clone(), other_up], true);
        assert!(!frame(vec![press(inside)], false).0);
        frame(vec![up.clone()], true);
        assert!(frame(vec![moved, press(inside)], true).0);
        assert!(!frame(vec![], true).0);
        assert!(!frame(vec![up], true).0);
    }

    #[test]
    fn replies_are_bounded_and_the_old_worker_epoch_cannot_be_reused() {
        let mut inbox = Inbox::default();
        assert!(inbox.begin().is_none());
        inbox.connection(WorkerState::Authenticated);
        let first = inbox.begin().unwrap();
        let permit = inbox.delivery.clone();
        assert!(permit.load(Ordering::Acquire));
        for request in 1..=EVENT_LIMIT as u32 + 1 {
            inbox.publish(Event::new(1, request, State::Rejected, None));
        }
        assert!(inbox.take(first).is_none());
        assert!(!permit.load(Ordering::Acquire));
        inbox.connection(WorkerState::Disconnected);
        inbox.publish(Event::armed(1, 9, 24872));
        assert!(inbox.begin().is_none());
        inbox.connection(WorkerState::Authenticated);
        assert!(inbox.take(first).is_none());
        let current = inbox.begin().unwrap();
        assert!(inbox.take(current).unwrap().1.is_empty());
    }

    #[test]
    fn a_release_observed_after_a_claim_invalidates_its_queued_lease() {
        let mut inbox = Inbox::default();
        inbox.connection(WorkerState::Authenticated);
        let epoch = inbox.begin().unwrap();
        inbox.input(WorkerInputState::ReceivingRemote);
        inbox.publish(Event::new(1, 2, State::Claimed, Some(7)));
        inbox.input(WorkerInputState::Local);
        let (current, events) = inbox.take(epoch).unwrap();
        let reply = events.front().unwrap();
        assert_eq!(reply.event.state, State::Claimed);
        assert_ne!(reply.lease_fence, current);
    }
}
