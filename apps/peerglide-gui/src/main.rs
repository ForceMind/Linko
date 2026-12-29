#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod app_icon;
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
mod audio_panel;
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
mod clipboard_drop;
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
mod clipboard_handoff;
#[cfg(any(windows, target_os = "macos"))]
mod clipboard_panel;
#[cfg(any(windows, target_os = "macos", all(test, target_os = "linux")))]
mod clipboard_prompt;
mod config_store;
mod connection_info;
mod cursor_overlay;
mod data_access;
mod desktop_state;
mod desktop_style;
mod desktop_ui;
mod device_hardware;
mod diagnostic_report;
mod discovery_panel;
#[cfg(any(windows, target_os = "macos"))]
mod display_inventory;
mod enrollment_store;
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
mod file_drop_reservation;
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
mod file_edge_drop;
mod file_panel;
mod gesture_lab;
mod gesture_rules;
mod icons;
mod layout_profiles;
mod layout_updates;
mod motion;
#[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
mod native_drop_panel;
mod pairing_discovery;
mod pairing_panel;
mod pairing_receipt;
pub mod pairing_supervisor;
mod quit_check;
mod resource_check;
#[cfg(any(windows, target_os = "macos"))]
mod route_plan;
#[cfg(any(windows, target_os = "macos"))]
mod route_projection;
mod settings_v3;
mod sharing_ui;
mod shell_ui;
mod visual_assets;
#[cfg(all(test, target_os = "linux"))]
mod visual_capture;
mod window_view;
mod worker_output;
mod worker_permissions;
mod workspace_ui;
use anyhow::{Context, Result};
use clap::Parser;
use eframe::egui::{self, RichText, Vec2};
use peerglide_protocol::worker::{
    WorkerEvent, WorkerInputEvent, WorkerInputState, WorkerPeerAddress, WorkerState,
    WorkerSwitchEvent, WorkerSwitchState,
};
use peerglide_transport::{self as transport, Identity};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU16, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(name = "peerglide-gui", version, about = "屏跃桌面控制面板")]
struct Options {
    /// 使用指定的配置与身份目录，不导入或迁移其他目录的数据与授权。
    #[arg(long, value_name = "DIRECTORY")]
    data_dir: Option<PathBuf>,
    /// 打开离线手势实验室，仅记录窗口内轨迹。
    #[arg(long)]
    gesture_lab: bool,
    /// Isolated GUI smoke geometry only; create a new report, never overwrite.
    #[arg(
        long,
        hide = true,
        requires = "data_dir",
        conflicts_with = "macos_quit_check_report"
    )]
    ui_layout_report: Option<PathBuf>,
    /// Isolated AppKit terminate integration check, never native input.
    #[arg(
        long,
        hide = true,
        requires = "data_dir",
        conflicts_with = "gesture_lab"
    )]
    macos_quit_check_report: Option<PathBuf>,
    /// CI-only owned-worker resource check; loopback communication, no input.
    #[arg(long, hide = true, requires = "data_dir", conflicts_with_all = ["gesture_lab", "ui_layout_report", "macos_quit_check_report"])]
    ci_resource_spec: Option<PathBuf>,
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families[&egui::FontFamily::Proportional].clone();
    for (name, weight) in [
        ("noto-sans-sc", 400.0),
        ("linko-semibold", 550.0),
        ("linko-heading", 650.0),
    ] {
        let mut data =
            egui::FontData::from_static(include_bytes!("../assets/fonts/NotoSansSC.ttf"));
        // Reuse the same licensed variable font bytes with real weight axes;
        // RichText::strong only changes color in egui, not the font weight.
        data.tweak.coords.push(b"wght", weight);
        fonts.font_data.insert(name.into(), Arc::new(data));
        if name != "noto-sans-sc" {
            let mut family = vec![name.to_owned()];
            family.extend(fallback.iter().cloned());
            fonts
                .families
                .insert(egui::FontFamily::Name(name.into()), family);
        }
    }
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "noto-sans-sc".into());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push("noto-sans-sc".into());
    ctx.set_fonts(fonts);
    let marker = egui::Id::unique("linko-fonts-installed");
    ctx.data_mut(|memory| memory.insert_temp(marker, true));
}

fn ensure_fonts(ctx: &egui::Context) {
    if !ctx.data(|memory| {
        memory
            .get_temp::<bool>(egui::Id::unique("linko-fonts-installed"))
            .unwrap_or(false)
    }) {
        install_fonts(ctx);
    }
}

fn edge_label(edge: &str) -> &'static str {
    match edge {
        "left" => "左侧",
        "right" => "右侧",
        "top" => "上侧",
        "bottom" => "下侧",
        _ => "未知方向",
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    peer_name: String,
    address: String,
    listen: bool,
    allow: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    shared_keyboard: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pointer_handoff: bool,
    native: bool,
    reconnect: bool,
    edge: String,
    dark: bool,
    fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pairing_receipt: Option<pairing_receipt::Record>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            peer_name: "另一台电脑".into(),
            address: String::new(),
            listen: true,
            allow: false,
            shared_keyboard: false,
            pointer_handoff: false,
            native: false,
            reconnect: false,
            edge: "right".into(),
            dark: false,
            fingerprint: None,
            pairing_receipt: None,
        }
    }
}

// Separate file: older input GUIs keep reading settings.json unchanged.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DesktopPreferences {
    tray_enabled: bool,
    close_to_tray: bool,
    reduce_motion: bool,
    cursor_trail: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionMode {
    Communication,
    Native,
    Probe,
}

struct RoutedLaunch {
    path: PathBuf,
    layout_fingerprint: String,
    local_fingerprint: String,
}

impl RoutedLaunch {
    fn recheck(&self, app: &App) -> Result<()> {
        let bytes = config_store::read(&self.path)?.context("分段布局草稿已移除")?;
        anyhow::ensure!(
            blake3::hash(&bytes).to_hex().as_str() == self.layout_fingerprint,
            "分段布局已变化，请重新打开确认窗口"
        );
        anyhow::ensure!(
            app.local_fingerprint().as_deref() == Some(self.local_fingerprint.as_str()),
            "本机身份已变化，请重新确认"
        );
        Ok(())
    }

    fn command(&self, executable: PathBuf, identity: PathBuf) -> Command {
        let mut command = Command::new(executable);
        command
            .args(["connect-routes", "--native", "--managed", "--identity"])
            .arg(identity)
            .arg("--layout")
            .arg(&self.path)
            .arg("--expected-layout-fingerprint")
            .arg(&self.layout_fingerprint)
            .arg("--expected-local-fingerprint")
            .arg(&self.local_fingerprint);
        command
    }
}

fn worker_executable() -> Result<PathBuf> {
    let executable = std::env::current_exe()?.with_file_name(if cfg!(windows) {
        "peerglide.exe"
    } else {
        "peerglide"
    });
    anyhow::ensure!(
        executable.is_file(),
        "缺少同目录的 peerglide 通信程序，请使用完整开发包"
    );
    Ok(executable)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceTab {
    Device,
    Layout,
    Permissions,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum MouseTab {
    Rules,
    Practice,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CollaborationTab {
    Clipboard,
    Files,
    Audio,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialog {
    NativeStart,
    Revoke,
    Reset,
    ForceStop,
    Recovery,
}
struct PeerAddressEdit {
    fingerprint: String,
    saved_address: String,
    address: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SetupStep {
    Identity,
    Find,
    Verify,
    Permissions,
    Layout,
}
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    Sharing,
    Devices,
    Displays,
    Transfers,
    Clipboard,
    Audio,
    Shortcuts,
    Settings,
    GestureLab,
    GestureRules,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    Overview,
    General,
    Permissions,
    Advanced,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContextMenuTarget {
    Local,
    Peer,
}
#[derive(Clone, Copy, Debug)]
struct ContextMenu {
    target: ContextMenuTarget,
    pos: egui::Pos2,
}
/// Coalesced lifecycle state cannot be dropped by a full diagnostic queue.
#[derive(Default)]
struct WorkerSnapshot(
    AtomicU16,
    AtomicU16,
    AtomicBool,
    AtomicBool,
    AtomicU16,
    std::sync::Mutex<Option<peerglide_protocol::layout_ipc::LayoutUpdate>>,
    std::sync::Mutex<Option<peerglide_protocol::layout_ipc::LayoutHint>>,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
    std::sync::Mutex<file_drop_reservation::Inbox>,
    Mutex<Option<std::net::SocketAddr>>,
);
impl WorkerSnapshot {
    fn peer_address_slot(&self) -> &Mutex<Option<std::net::SocketAddr>> {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
        let slot = &self.8;
        #[cfg(not(any(all(windows, target_env = "msvc"), target_os = "macos", test)))]
        let slot = &self.7;
        slot
    }

    fn set_peer_address(&self, address: Option<std::net::SocketAddr>) {
        if let Ok(mut slot) = self.peer_address_slot().lock() {
            *slot = address;
        }
    }

    fn peer_address(&self) -> Option<std::net::SocketAddr> {
        if self.2.load(Ordering::Acquire) || self.3.load(Ordering::Acquire) {
            return None;
        }
        self.peer_address_slot().lock().ok().and_then(|slot| *slot)
    }

    fn publish_switch(&self, state: WorkerSwitchState) {
        let value = match state {
            WorkerSwitchState::Idle => 1,
            WorkerSwitchState::Pending => 2,
            WorkerSwitchState::Denied => 3,
            WorkerSwitchState::TimedOut => 4,
            WorkerSwitchState::PeerUnavailable => 5,
        };
        self.4.store(value, Ordering::Release);
    }
    fn take_switch(&self, connected: bool) -> Option<WorkerSwitchState> {
        if !connected {
            return None;
        }
        match self.4.swap(0, Ordering::AcqRel) {
            1 => Some(WorkerSwitchState::Idle),
            2 => Some(WorkerSwitchState::Pending),
            3 => Some(WorkerSwitchState::Denied),
            4 => Some(WorkerSwitchState::TimedOut),
            5 => Some(WorkerSwitchState::PeerUnavailable),
            _ => None,
        }
    }
    fn publish_input(&self, state: WorkerInputState, terminal: bool) {
        let code = match state {
            WorkerInputState::Disabled => 1,
            WorkerInputState::Local => 2,
            WorkerInputState::ControllingRemote => 3,
            WorkerInputState::ReceivingRemote => 4,
            WorkerInputState::Recovering => 5,
            WorkerInputState::RecoveryUnconfirmed => 6,
            WorkerInputState::Unavailable => 7,
        };
        self.1
            .store(code | if terminal { 0x100 } else { 0 }, Ordering::Release);
    }
    fn take_input(&self) -> Option<(WorkerInputState, bool)> {
        let code = self.1.swap(0, Ordering::AcqRel);
        let state = match code & 0xff {
            1 => WorkerInputState::Disabled,
            2 => WorkerInputState::Local,
            3 => WorkerInputState::ControllingRemote,
            4 => WorkerInputState::ReceivingRemote,
            5 => WorkerInputState::Recovering,
            6 => WorkerInputState::RecoveryUnconfirmed,
            7 => WorkerInputState::Unavailable,
            _ => return None,
        };
        Some((state, code & 0x100 != 0))
    }

    fn publish(&self, state: WorkerState) {
        if matches!(
            state,
            WorkerState::Listening
                | WorkerState::Reconnecting
                | WorkerState::Disconnected
                | WorkerState::Stopped
                | WorkerState::Failed
                | WorkerState::WaitingForPeer
                | WorkerState::PeerWaitExpired
        ) {
            self.publish_switch(WorkerSwitchState::Idle);
            self.set_peer_address(None);
        }
        let code = match state {
            WorkerState::Listening => 1,
            WorkerState::Reconnecting => 2,
            WorkerState::Disconnected => 3,
            WorkerState::Authenticated => 4,
            WorkerState::ProbePassed => 5,
            WorkerState::Stopped => 6,
            WorkerState::Failed => 7,
            WorkerState::WaitingForPeer => 8,
            WorkerState::PeerWaitExpired => 9,
        };
        let mut old = self.0.load(Ordering::Relaxed);
        loop {
            let next = (old & 0x100)
                | code
                | if state == WorkerState::ProbePassed {
                    0x100
                } else {
                    0
                };
            match self
                .0
                .compare_exchange_weak(old, next, Ordering::Release, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(current) => old = current,
            }
        }
    }
    fn take(&self) -> (Option<WorkerState>, bool) {
        let value = self.0.swap(0, Ordering::AcqRel);
        let state = match value & 0xff {
            1 => Some(WorkerState::Listening),
            2 => Some(WorkerState::Reconnecting),
            3 => Some(WorkerState::Disconnected),
            4 => Some(WorkerState::Authenticated),
            5 => Some(WorkerState::ProbePassed),
            6 => Some(WorkerState::Stopped),
            7 => Some(WorkerState::Failed),
            8 => Some(WorkerState::WaitingForPeer),
            9 => Some(WorkerState::PeerWaitExpired),
            _ => None,
        };
        (state, value & 0x100 != 0)
    }
}
fn read_worker_output(
    mut reader: impl BufRead,
    snapshot: Arc<WorkerSnapshot>,
    diagnostics: mpsc::SyncSender<String>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    loop {
        let line = match worker_output::read_line(&mut reader) {
            Ok(Some(worker_output::Line::Text(line))) => line,
            Ok(Some(worker_output::Line::Oversized | worker_output::Line::InvalidEncoding)) => {
                snapshot.3.store(true, Ordering::Release);
                let _ = diagnostics
                    .try_send("工作进程输出无效或超过限制，最终状态需要重新确认。".into());
                wake();
                continue;
            }
            Ok(None) => break,
            Err(_) => {
                snapshot.3.store(true, Ordering::Release);
                break;
            }
        };
        if let Some(event) = WorkerEvent::parse(&line) {
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
            if let Ok(mut inbox) = snapshot.7.lock() {
                inbox.connection(event.state);
            }
            snapshot.publish(event.state);
        } else if line.starts_with(WorkerPeerAddress::PREFIX) {
            // This private endpoint record is never forwarded to the diagnostic log.
            snapshot
                .set_peer_address(WorkerPeerAddress::parse(&line).map(WorkerPeerAddress::address));
        } else if let Some(event) = WorkerInputEvent::parse(&line) {
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
            if let Ok(mut inbox) = snapshot.7.lock() {
                if event.terminal {
                    inbox.revoke_delivery();
                }
                inbox.input(event.state);
            }
            snapshot.publish_input(event.state, event.terminal);
        } else if let Some(event) = WorkerSwitchEvent::parse(&line) {
            snapshot.publish_switch(event.state);
        } else if let Some(event) = peerglide_protocol::layout_ipc::LayoutUpdate::parse(&line) {
            if event.applied.is_some() {
                if let Ok(mut reply) = snapshot.5.lock() {
                    *reply = Some(event);
                }
            }
        } else if let Some(hint) = peerglide_protocol::layout_ipc::LayoutHint::parse(&line) {
            if let Ok(mut slot) = snapshot.6.lock() {
                *slot = Some(hint);
            }
        } else if let Some(_event) = peerglide_protocol::file_drop_ipc::Event::parse(&line) {
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos", test))]
            if let Ok(mut inbox) = snapshot.7.lock() {
                inbox.publish(_event);
            }
        } else if !line.starts_with(peerglide_protocol::file_drop_ipc::NAME_PREFIX) {
            let _ = diagnostics.try_send(bounded_diagnostic(&line));
        }
        wake();
    }
    snapshot.publish_switch(WorkerSwitchState::Idle);
    snapshot.2.store(true, Ordering::Release);
    drop(diagnostics);
    wake();
}

/// Worker diagnostics are shown and copied only up to the largest valid summary.
fn bounded_diagnostic(line: &str) -> String {
    let limit = peerglide_platform::input_diagnostics::MAX_SUMMARY_BYTES;
    line.chars().take(limit).collect()
}

fn read_worker_diagnostics(
    mut reader: impl BufRead,
    diagnostics: mpsc::SyncSender<String>,
    summary: &Mutex<diagnostic_report::Latest>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    use diagnostic_report::Seen;
    loop {
        let mut summary_updated = false;
        let line = match worker_output::read_line(&mut reader) {
            Ok(Some(worker_output::Line::Text(line))) => {
                let seen = match summary.lock() {
                    Ok(mut latest) => latest.observe(&line),
                    Err(_) => Seen::Other,
                };
                summary_updated = seen != Seen::Other;
                if seen == Seen::Quiet {
                    wake();
                    continue;
                }
                bounded_diagnostic(&line)
            }
            Ok(Some(worker_output::Line::Oversized)) => "工作进程诊断超过限制，已省略该行。".into(),
            Ok(Some(worker_output::Line::InvalidEncoding)) => {
                "工作进程诊断编码无效，已省略该行。".into()
            }
            Ok(None) | Err(_) => break,
        };
        if diagnostics.try_send(line).is_ok() || summary_updated {
            wake();
        }
    }
    drop(diagnostics);
    wake();
}

struct App {
    workspace_peer_selected: bool,
    workspace_zoom: f32,
    layout_undo: Vec<String>,
    layout_redo: Vec<String>,
    context_menu: Option<ContextMenu>,
    #[cfg(any(windows, target_os = "macos"))]
    display_inventory: display_inventory::Panel,
    #[cfg(any(windows, target_os = "macos"))]
    route_plan: route_plan::Panel,
    /// Explicit sidebar choice; None follows the window width.
    sidebar_open: bool,
    page_motion: motion::Retrigger<u8>,
    capsule_motion: motion::Retrigger<(&'static str, desktop_style::Tone)>,
    notice_details: bool,
    connection_details_open: bool,
    layout_profiles: layout_profiles::Panel,
    peer_address_edit: Option<PeerAddressEdit>,
    settings_section: SettingsSection,
    recording_mode: bool,
    layout_report: Option<PathBuf>,
    layout_geometry: std::collections::BTreeMap<String, [f32; 4]>,
    device_tab: DeviceTab,
    mouse_tab: MouseTab,
    collaboration_tab: CollaborationTab,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    audio_panel: audio_panel::Panel,
    #[cfg(any(windows, target_os = "macos"))]
    clipboard_panel: clipboard_panel::Panel,
    file_panel: file_panel::Panel,
    window_view: window_view::Panel,
    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
    file_drop_sequence: u32,
    wizard: Option<SetupStep>,
    wizard_name: String,
    wizard_address: String,
    wizard_listen: bool,
    wizard_allow: bool,
    dialog: Option<Dialog>,
    native_confirmation: bool,
    pending_routed: Option<RoutedLaunch>,
    routed_active: bool,
    active_mode: Option<SessionMode>,
    pending_start: Option<SessionMode>,
    layout_request: Option<layout_updates::Pending>,
    layout_sequence: u32,
    layout_active: Option<peerglide_protocol::Edge>,
    input_state: Option<WorkerInputState>,
    switch_state: Option<WorkerSwitchState>,
    input_terminal: bool,
    recovery_blocked: bool,
    close_requested: bool,
    exit_confirmed: bool,
    permission_report: Option<peerglide_platform::context::PermissionReport>,
    worker_permissions: worker_permissions::Checker,
    desktop_preferences: DesktopPreferences,
    cursor_overlay: cursor_overlay::Overlay,
    desktop_store: Option<config_store::Store>,
    tray: Option<peerglide_platform::tray::Tray>,
    tray_mailbox: Arc<peerglide_platform::tray::Mailbox>,
    application_menu: Option<peerglide_platform::application_menu::Owner>,
    application_menu_error: Option<String>,
    quit_check: Option<quit_check::Check>,
    quit_check_mode: bool,
    resource_check_mode: bool,
    resource_check: Option<resource_check::Check>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
    window_hidden: bool,
    screen_drag: Option<(egui::Vec2, egui::Pos2, egui::Rect)>,
    discovery: discovery_panel::Panel,
    gesture_lab: gesture_lab::GestureLab,
    gesture_rules: gesture_rules::RuleEditor,
    dir: PathBuf,
    config: Config,
    config_store: Option<config_store::Store>,
    enrollment_blocked: bool,
    instance_lock: Option<config_store::Lock>,
    page: Page,
    import_path: String,
    use_connection_info: bool,
    connection_text: String,
    loaded_connection_info: Option<blake3::Hash>,
    connection_addresses: Vec<std::net::SocketAddr>,
    confirmed_fingerprint: Option<String>,
    notice: String,
    child: Option<Child>,
    events: Option<mpsc::Receiver<String>>,
    worker_state: Option<Arc<WorkerSnapshot>>,
    status: String,
    connected: bool,
    waiting_for_peer: bool,
    peer_wait_expired: bool,
    last_failure: bool,
    logs: VecDeque<String>,
    input_summary: Arc<Mutex<diagnostic_report::Latest>>,
    stopping: Option<Instant>,
    pairing_panel: pairing_panel::Panel,
    pairing_open: bool,
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>, dir: PathBuf) -> Self {
        install_fonts(&cc.egui_ctx);
        let app = Self::load(dir);
        app.theme(&cc.egui_ctx);
        let mut app = app;
        let wake_context = cc.egui_ctx.clone();
        app.wake_ui = Arc::new(move || {
            wake_context.request_repaint();
        });
        app.tray_mailbox = peerglide_platform::tray::Mailbox::new(app.wake_ui.clone());
        match peerglide_platform::application_menu::install(app.tray_mailbox.clone()) {
            Ok(owner) => app.application_menu = Some(owner),
            Err(error) => {
                app.application_menu_error = Some(format!("{error:#}"));
                app.notice = "退出恢复入口未就绪，本窗口只能使用通信诊断，不能开启键鼠。请重新打开本版检查。".into();
            }
        }
        app.sync_tray(&cc.egui_ctx);
        app
    }
    fn load(dir: PathBuf) -> Self {
        let mut notice = String::new();
        let instance_lock = std::fs::create_dir_all(&dir)
            .map_err(anyhow::Error::from)
            .and_then(|_| config_store::lock(&dir.join("gui-instance.lock")))
            .map_err(|e| {
                notice = format!("当前为只读窗口：{e:#}");
                e
            })
            .ok();
        if instance_lock.is_some() {
            match enrollment_store::recover(&dir) {
                Ok(true) => notice = "已完成上次设备登记收尾，键鼠与接收权限保持关闭。".into(),
                Ok(false) => (),
                Err(error) => notice = format!("设备登记恢复未完成，原文件已保留：{error:#}"),
            }
        }
        let enrollment_blocked = enrollment_store::ensure_idle(&dir.join("settings.json")).is_err();
        let (config_store, config) =
            match config_store::Store::open::<Config>(dir.join("settings.json")) {
                Ok((store, config)) => (Some(store), config),
                Err(e) => {
                    notice.push_str(&format!(" 设置已保留，需要恢复：{e:#}"));
                    (None, Config::default())
                }
            };
        let (desktop_store, desktop_preferences) =
            match config_store::Store::open::<DesktopPreferences>(
                dir.join("desktop-preferences.json"),
            ) {
                Ok((store, preferences)) => (Some(store), preferences),
                Err(error) => {
                    notice.push_str(&format!(" 桌面选项已保留，当前不可编辑：{error:#}"));
                    (None, DesktopPreferences::default())
                }
            };
        let mut app = Self {
            recording_mode: false,
            layout_report: None,
            layout_geometry: std::collections::BTreeMap::new(),
            workspace_peer_selected: false,
            workspace_zoom: 1.0,
            layout_undo: Vec::new(),
            layout_redo: Vec::new(),
            context_menu: None,
            #[cfg(any(windows, target_os = "macos"))]
            display_inventory: display_inventory::Panel::default(),
            #[cfg(any(windows, target_os = "macos"))]
            route_plan: route_plan::Panel::default(),
            sidebar_open: false,
            page_motion: motion::Retrigger::default(),
            capsule_motion: motion::Retrigger::default(),
            notice_details: false,
            connection_details_open: false,
            layout_profiles: layout_profiles::Panel::default(),
            peer_address_edit: None,
            settings_section: SettingsSection::General,
            device_tab: DeviceTab::Device,
            mouse_tab: MouseTab::Rules,
            collaboration_tab: CollaborationTab::Clipboard,
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            audio_panel: audio_panel::Panel::default(),
            #[cfg(any(windows, target_os = "macos"))]
            clipboard_panel: clipboard_panel::Panel::default(),
            file_panel: file_panel::Panel::default(),
            window_view: window_view::Panel::default(),
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            file_drop_sequence: 0,
            wizard: None,
            wizard_name: config.peer_name.clone(),
            wizard_address: config.address.clone(),
            wizard_listen: config.listen,
            wizard_allow: false,
            dialog: None,
            native_confirmation: false,
            pending_routed: None,
            routed_active: false,
            active_mode: None,
            pending_start: None,
            layout_request: None,
            layout_sequence: 0,
            layout_active: None,
            input_state: None,
            switch_state: None,
            input_terminal: false,
            recovery_blocked: false,
            close_requested: false,
            exit_confirmed: false,
            permission_report: None,
            worker_permissions: worker_permissions::Checker::default(),
            desktop_preferences,
            cursor_overlay: cursor_overlay::Overlay::default(),
            desktop_store,
            tray: None,
            tray_mailbox: peerglide_platform::tray::Mailbox::new(Arc::new(|| {})),
            application_menu: None,
            application_menu_error: None,
            quit_check: None,
            quit_check_mode: false,
            resource_check_mode: false,
            resource_check: None,
            wake_ui: Arc::new(|| {}),
            window_hidden: false,
            screen_drag: None,
            discovery: discovery_panel::Panel::default(),
            gesture_lab: gesture_lab::GestureLab::new(&dir),
            gesture_rules: gesture_rules::RuleEditor::new(&dir),
            dir,
            config,
            config_store,
            enrollment_blocked,
            instance_lock,
            page: Page::Displays,
            import_path: String::new(),
            use_connection_info: false,
            connection_text: String::new(),
            loaded_connection_info: None,
            connection_addresses: Vec::new(),
            confirmed_fingerprint: None,
            notice,
            child: None,
            events: None,
            worker_state: None,
            status: "离线".into(),
            connected: false,
            waiting_for_peer: false,
            peer_wait_expired: false,
            last_failure: false,
            logs: VecDeque::new(),
            input_summary: Arc::default(),
            stopping: None,
            pairing_panel: pairing_panel::Panel::default(),
            pairing_open: false,
        };
        if let Err(e) = std::fs::create_dir_all(&app.dir) {
            app.notice = e.to_string();
        }
        if let Err(error) = app.validate_pairing_receipt() {
            app.config_store = None;
            app.notice = format!("配对收据需要核验，原文件保留且当前只读：{error:#}");
        }
        app
    }
    fn theme(&self, ctx: &egui::Context) {
        ensure_fonts(ctx);
        desktop_style::install(ctx, self.config.dark);
        motion::set_reduced(ctx, self.desktop_preferences.reduce_motion);
    }
    fn save(&mut self) {
        if let Err(e) = self.save_config() {
            self.notice = e.to_string();
        }
    }
    fn save_config(&mut self) -> Result<()> {
        anyhow::ensure!(!self.resource_check_mode, "隔离资源检查不修改既定设置");
        anyhow::ensure!(!self.quit_check_mode, "隔离退出检查不会保存设备设置");
        anyhow::ensure!(!self.pairing_open, "请先结束当前配对再修改设备设置");
        self.validate_pairing_receipt()?;
        anyhow::ensure!(self.instance_lock.is_some(), "另一窗口正在使用此数据目录");
        self.config_store
            .as_mut()
            .context("设置需要恢复，原文件已保留")?
            .save(&self.config)?;
        self.peer_wait_expired = false;
        Ok(())
    }
    fn identity_dir(&self) -> PathBuf {
        self.dir.join("identity")
    }
    fn validate_pairing_receipt(&self) -> Result<()> {
        if let Some(receipt) = &self.config.pairing_receipt {
            let local = Identity::load(&self.identity_dir())?;
            let peer = transport::read_certificate(&self.dir.join("trusted-peer.crt.der"))?;
            let peer_fp = transport::fingerprint(&peer);
            anyhow::ensure!(
                self.config.fingerprint.as_deref() == Some(peer_fp.as_str()),
                "收据与已登记证书不一致"
            );
            receipt.validate(
                &local.fingerprint(),
                Some(&peer_fp),
                self.config.allow,
                self.config.native,
                self.config.reconnect,
            )?;
        }
        Ok(())
    }
    fn pairing_pending(&self) -> bool {
        self.config
            .pairing_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.phase() == pairing_receipt::Phase::Pending)
    }
    fn ensure_pairing_ready(&self) -> Result<()> {
        self.validate_pairing_receipt()?;
        anyhow::ensure!(
            !self.pairing_pending(),
            "本机登记还在等待另一台回执，请重新核验或撤销后再连接"
        );
        anyhow::ensure!(!self.pairing_open, "请先结束配对再开启会话");
        Ok(())
    }
    fn local_fingerprint(&self) -> Option<String> {
        Identity::load(&self.identity_dir())
            .ok()
            .map(|i| i.fingerprint())
    }
    fn stage_discovery_address(&mut self, address: std::net::SocketAddr) -> Result<()> {
        anyhow::ensure!(
            self.idle_writable() && !self.recovery_blocked && !self.pairing_pending(),
            "请先停止会话并处理待确认状态"
        );
        self.open_advanced_setup();
        self.pending_start = None;
        self.loaded_connection_info = None;
        self.connection_addresses.clear();
        self.wizard_address = address.to_string();
        self.wizard_listen = false;
        Ok(())
    }
    fn peer_address_editable(&self) -> bool {
        self.idle_writable()
            && !self.config.listen
            && self.config.fingerprint.is_some()
            && !self.pairing_pending()
            && !self.recovery_blocked
            && !self.enrollment_blocked
            && self.wizard.is_none()
            && self.dialog.is_none()
    }
    fn open_peer_address_editor(&mut self) {
        if !self.peer_address_editable() {
            return;
        }
        let Some(fingerprint) = self.config.fingerprint.clone() else {
            return;
        };
        self.peer_address_edit = Some(PeerAddressEdit {
            fingerprint,
            saved_address: self.config.address.clone(),
            address: self.config.address.clone(),
        });
    }
    fn save_peer_address(&mut self, edit: &PeerAddressEdit) -> Result<()> {
        anyhow::ensure!(self.peer_address_editable(), "当前不能修改连接地址");
        anyhow::ensure!(
            self.config.fingerprint.as_deref() == Some(edit.fingerprint.as_str())
                && self.config.address == edit.saved_address,
            "设备登记或连接地址已更新，请重新打开"
        );
        let address = edit
            .address
            .trim()
            .parse::<std::net::SocketAddr>()
            .context("请输入另一台的 IP 地址和端口")?;
        anyhow::ensure!(
            address.port() != 0
                && !address.ip().is_unspecified()
                && !address.ip().is_multicast()
                && address.ip() != std::net::IpAddr::V4(std::net::Ipv4Addr::BROADCAST),
            "请输入有效的单播地址和端口"
        );
        self.verified_peer_certificate()?;
        let previous = std::mem::replace(&mut self.config.address, address.to_string());
        if let Err(error) = self.save_config() {
            self.config.address = previous;
            return Err(error);
        }
        self.native_confirmation = false;
        self.pending_start = None;
        Ok(())
    }
    fn verified_peer_certificate(&self) -> Result<PathBuf> {
        let cert = self.dir.join("trusted-peer.crt.der");
        let bytes = transport::read_certificate(&cert).context("请先在“设备”页登记可信设备")?;
        anyhow::ensure!(
            self.config.fingerprint.as_deref() == Some(transport::fingerprint(&bytes).as_str()),
            "已登记的证书发生变化，请重新明确登记"
        );
        Ok(cert)
    }

    fn candidate(&self) -> Result<Vec<u8>> {
        if self.use_connection_info {
            anyhow::ensure!(
                self.loaded_connection_info == Some(blake3::hash(self.connection_text.as_bytes())),
                "请先读取当前连接信息，修改后需要重新核验"
            );
            Ok(connection_info::decode(&self.connection_text)?.certificate)
        } else {
            transport::read_certificate(std::path::Path::new(self.import_path.trim()))
        }
    }
    fn read_connection_info(&mut self) -> Result<()> {
        anyhow::ensure!(self.idle_writable(), "请先停止会话并恢复设置写入");
        self.confirmed_fingerprint = None;
        self.loaded_connection_info = None;
        self.connection_addresses.clear();
        let info = connection_info::decode(&self.connection_text)?;
        let local = Identity::load(&self.identity_dir()).context("请先创建本机身份")?;
        anyhow::ensure!(
            info.certificate != local.certificate,
            "这是本机信息，请粘贴另一台电脑的信息"
        );
        self.use_connection_info = true;
        self.connection_addresses = info.addresses;
        self.loaded_connection_info = Some(blake3::hash(self.connection_text.as_bytes()));
        if !self.connection_addresses.is_empty() {
            self.wizard_listen = false;
            self.wizard_address = if self.connection_addresses.len() == 1 {
                self.connection_addresses[0].to_string()
            } else {
                String::new()
            };
        } else {
            self.wizard_listen = true;
            self.wizard_address.clear();
        }
        // This is draft data only: no certificate/config writes or permissions.
        self.wizard = Some(SetupStep::Verify);
        Ok(())
    }
    fn local_connection_info(&self) -> Result<String> {
        let identity = Identity::load(&self.identity_dir()).context("请先创建本机身份")?;
        let mut addresses = Vec::new();
        if self.wizard_listen {
            for interface in
                if_addrs::get_if_addrs().context("无法读取本机网卡地址，请使用高级登记")?
            {
                if let std::net::IpAddr::V4(ip) = interface.ip() {
                    if !ip.is_loopback()
                        && !ip.is_unspecified()
                        && !ip.is_multicast()
                        && !ip.is_broadcast()
                        && (ip.is_private() || ip.is_link_local())
                    {
                        addresses.push(std::net::SocketAddr::from((ip, 24870)));
                    }
                }
            }
            addresses.sort_unstable();
            addresses.dedup();
            anyhow::ensure!(
                !addresses.is_empty(),
                "未找到局域网 IPv4，请检查网络或使用高级登记"
            );
        }
        connection_info::encode(&identity.certificate, &addresses)
    }
    fn enroll(&mut self) -> Result<()> {
        anyhow::ensure!(!self.resource_check_mode, "隔离资源检查不更换登记");
        anyhow::ensure!(
            self.instance_lock.is_some() && self.config_store.is_some(),
            "登记设备前需要可写入的设置"
        );
        anyhow::ensure!(self.child.is_none(), "登记设备前请先停止当前会话");
        self.native_confirmation = false;
        self.pending_start = None;
        self.screen_drag = None;
        let confirmed = self
            .confirmed_fingerprint
            .take()
            .context("请先在两台电脑上独立核对指纹")?;
        let bytes = self.candidate()?;
        anyhow::ensure!(
            transport::fingerprint(&bytes) == confirmed,
            "证书已变化，请重新核对指纹"
        );
        let local = Identity::load(&self.identity_dir()).context("请先创建可用的本机身份")?;
        anyhow::ensure!(bytes != local.certificate, "请选择另一台电脑的证书");
        let mut next = self.config.clone();
        next.fingerprint = Some(transport::fingerprint(&bytes));
        next.allow = false;
        next.shared_keyboard = false;
        next.pointer_handoff = false;
        next.native = false;
        next.pairing_receipt = None;
        self.stop_data_jobs();
        let result =
            enrollment_store::commit(self.config_store.as_mut().unwrap(), &next, Some(&bytes));
        if let Err(error) = result {
            self.enrollment_blocked =
                enrollment_store::ensure_idle(&self.dir.join("settings.json")).is_err();
            self.config_store = None;
            return Err(error).context("设备登记未完成，请重新打开屏跃检查收尾；不会开启键鼠");
        }
        self.config = next;
        Ok(())
    }
    fn start(&mut self, probe: bool) -> Result<()> {
        self.start_mode(if probe {
            SessionMode::Probe
        } else {
            SessionMode::Communication
        })
    }
    fn start_mode(&mut self, mode: SessionMode) -> Result<()> {
        self.start_mode_with_diagnostics(mode, false)
    }
    fn start_mode_with_diagnostics(&mut self, mode: SessionMode, diagnostics: bool) -> Result<()> {
        if self.resource_check_mode {
            anyhow::ensure!(
                mode == SessionMode::Communication
                    && !self.config.native
                    && !self.config.allow
                    && !self.config.reconnect
                    && !self.config.listen
                    && self
                        .config
                        .address
                        .parse::<std::net::SocketAddr>()?
                        .ip()
                        .is_loopback(),
                "资源检查仅允许回环无输入通信"
            );
        }
        self.ensure_pairing_ready()?;
        anyhow::ensure!(!self.quit_check_mode, "隔离退出检查不会启动设备会话");
        let probe = mode == SessionMode::Probe;
        anyhow::ensure!(
            mode != SessionMode::Native || cfg!(any(windows, target_os = "macos")),
            "此平台只支持通信诊断，原生输入尚未实现"
        );
        anyhow::ensure!(
            mode != SessionMode::Native || self.native_exit_protected(),
            "退出恢复入口未就绪，不能开启新的键鼠会话；仍可使用通信诊断"
        );
        anyhow::ensure!(self.stopping.is_none(), "停止和恢复尚未完成");
        anyhow::ensure!(
            mode != SessionMode::Native || !self.recovery_blocked,
            "上次输入恢复未确认，本窗口只允许通信诊断"
        );
        anyhow::ensure!(self.instance_lock.is_some(), "另一窗口正在使用此数据目录");
        anyhow::ensure!(self.child.is_none(), "已有会话正在运行");
        let local = Identity::load(&self.identity_dir()).context("请先在“设备”页创建本机身份")?;
        let cert = self.verified_peer_certificate()?;
        if !self.config.listen || probe {
            self.config
                .address
                .parse::<std::net::SocketAddr>()
                .context("请输入另一台的 IP 地址和端口")?;
        }
        if !self.resource_check_mode {
            self.save_config()?;
        }
        let executable = worker_executable()?;
        let peer_fingerprint = self
            .config
            .fingerprint
            .as_deref()
            .context("缺少已登记证书指纹")?;
        let cmd = self.worker_command(
            executable,
            cert,
            mode,
            diagnostics,
            (&local.fingerprint(), peer_fingerprint),
        );
        #[cfg(any(windows, target_os = "macos"))]
        let cmd = {
            let mut cmd = cmd;
            self.configure_receive_display(&mut cmd, mode)?;
            cmd
        };
        self.spawn_session(cmd, mode, false)
    }

    fn spawn_session(&mut self, mut cmd: Command, mode: SessionMode, routed: bool) -> Result<()> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd.spawn()?;
        let (tx, rx) = mpsc::sync_channel(128);
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let output_tx = tx.clone();
        let snapshot = Arc::new(WorkerSnapshot::default());
        let output_state = snapshot.clone();
        let output_wake = self.wake_ui.clone();
        std::thread::spawn(move || {
            read_worker_output(BufReader::new(stdout), output_state, output_tx, output_wake);
        });
        let error_wake = self.wake_ui.clone();
        let input_summary = Arc::default();
        let error_summary = Arc::clone(&input_summary);
        std::thread::spawn(move || {
            read_worker_diagnostics(BufReader::new(stderr), tx, &error_summary, error_wake);
        });
        self.child = Some(child);
        self.layout_active = None;
        self.layout_request = None;
        self.layout_sequence = 0;
        self.active_mode = Some(mode);
        self.routed_active = routed;
        self.waiting_for_peer = false;
        self.peer_wait_expired = false;
        self.switch_state = None;
        self.input_terminal = false;
        self.input_state = Some(if mode == SessionMode::Native {
            WorkerInputState::Unavailable
        } else {
            WorkerInputState::Disabled
        });
        self.events = Some(rx);
        self.worker_state = Some(snapshot);
        self.input_summary = input_summary;
        self.logs.clear();
        self.connected = false;
        self.stopping = None;
        self.last_failure = false;
        self.status = "正在启动".into();
        Ok(())
    }
    fn native_cleanup_reported(&self) -> bool {
        self.worker_state.as_ref().is_some_and(|snapshot| {
            snapshot.2.load(Ordering::Acquire) && !snapshot.3.load(Ordering::Acquire)
        }) && self.input_terminal
            && matches!(
                self.input_state,
                Some(WorkerInputState::Local | WorkerInputState::Disabled)
            )
            && !self.recovery_blocked
    }
    fn worker_command(
        &self,
        executable: PathBuf,
        cert: PathBuf,
        mode: SessionMode,
        diagnostics: bool,
        fingerprints: (&str, &str),
    ) -> Command {
        let probe = mode == SessionMode::Probe;
        let diagnostics = diagnostics && mode == SessionMode::Native;
        let mut cmd = Command::new(executable);
        if self.config.listen && !probe {
            cmd.args(["listen", "--listen-dual-stack"]);
        } else {
            cmd.arg("connect").arg(&self.config.address).args([
                "--bind",
                if self.resource_check_mode {
                    "127.0.0.1:0"
                } else if self
                    .config
                    .address
                    .parse::<std::net::SocketAddr>()
                    .is_ok_and(|address| address.is_ipv6())
                {
                    "[::]:0"
                } else {
                    "0.0.0.0:0"
                },
            ]);
        }
        cmd.arg("--identity")
            .arg(self.identity_dir())
            .arg("--peer-cert")
            .arg(cert)
            .arg("--edge")
            .arg(&self.config.edge)
            .arg("--managed")
            .args(["--expected-local-fingerprint", fingerprints.0])
            .args(["--expected-peer-fingerprint", fingerprints.1]);
        if self.config.reconnect && !probe && !diagnostics {
            cmd.arg("--reconnect");
        } else if !self.config.listen && !probe {
            cmd.args(["--wait-for-peer-secs", "60"]);
        }
        if probe {
            cmd.arg("--probe");
        } else if mode == SessionMode::Native {
            if self.config.allow {
                cmd.arg("--allow-control");
                if self.config.fingerprint.as_deref() == Some(fingerprints.1)
                    && !self.pairing_pending()
                {
                    if self.config.shared_keyboard {
                        cmd.arg("--shared-keyboard");
                    }
                    if self.config.pointer_handoff {
                        cmd.arg("--pointer-handoff");
                    }
                }
            }
            cmd.arg("--native");
            if diagnostics {
                cmd.arg("--input-diagnostics");
            }
        }
        cmd
    }
    fn resend_stop(&mut self) -> Result<()> {
        self.pending_start = None;
        self.cancel_drop_handoffs();
        let child = self.child.as_mut().context("没有活动工作进程")?;
        let stdin = child.stdin.as_mut().context("工作进程的停止通道不可用")?;
        stdin.write_all(b"stop\n").context("再次发送停止请求失败")?;
        stdin.flush()?;
        if self.stopping.is_none() {
            self.stopping = Some(Instant::now());
        }
        self.connected = false;
        Ok(())
    }
    fn stop(&mut self) {
        #[cfg(target_os = "macos")]
        self.worker_permissions.cancel_permission();
        self.window_view.stop();
        self.cancel_drop_handoffs();
        self.layout_request = None;
        self.pairing_panel.cancel();
        self.switch_state = None;
        self.waiting_for_peer = false;
        self.pending_start = None;
        self.native_confirmation = false;
        if self.pending_routed.take().is_some() && self.dialog == Some(Dialog::NativeStart) {
            self.dialog = None;
        }
        self.screen_drag = None;
        if let Some(child) = &mut self.child {
            if self.input_terminal {
                self.connected = false;
                self.status = "清理已报告，正在等待工作进程退出".into();
                return;
            }
            if self.stopping.is_none() {
                let sent = child
                    .stdin
                    .as_mut()
                    .map(|stdin| stdin.write_all(b"stop\n").and_then(|_| stdin.flush()));
                if !matches!(sent, Some(Ok(()))) {
                    if self.active_mode == Some(SessionMode::Native) {
                        self.recovery_blocked = true;
                    }
                    self.notice = "未能发送停止请求，请检查工作进程状态".into();
                }
                self.stopping = Some(Instant::now());
            }
            self.connected = false;
            self.input_state = Some(WorkerInputState::Recovering);
            self.status = "正在停止并恢复本机控制".into();
        }
    }
    fn mark_stop_timeout(&mut self) {
        self.pending_start = None;
        if self.input_terminal {
            self.notice = "已收到最终清理状态，仍在等待工作进程与输出通道结束。".into();
            return;
        }
        if self.active_mode == Some(SessionMode::Native) {
            self.recovery_blocked = true;
            self.input_state = Some(WorkerInputState::RecoveryUnconfirmed);
            self.notice = "停止尚未完成。请查看恢复状态；不会自动启动新键鼠会话。".into();
        } else {
            self.notice =
                "通信进程停止尚未完成，未开启原生输入。等待退出或明确结束后再开始新会话。".into();
        }
    }
    fn request_native(&mut self) -> Result<()> {
        self.request_native_with_diagnostics(false)
    }
    fn request_native_with_diagnostics(&mut self, diagnostics: bool) -> Result<()> {
        if self.resource_check_mode {
            self.native_confirmation = false;
            anyhow::bail!("隔离资源检查绝不允许键鼠");
        }
        anyhow::ensure!(
            std::mem::take(&mut self.native_confirmation),
            "请明确确认启动真实键鼠"
        );
        self.ensure_pairing_ready()?;
        anyhow::ensure!(!self.quit_check_mode, "隔离退出检查不会开启键鼠");
        anyhow::ensure!(
            !self.recovery_blocked && self.stopping.is_none(),
            "恢复未确认，不能开始新的键鼠会话"
        );
        anyhow::ensure!(
            self.native_exit_protected(),
            "退出恢复入口未就绪，不能开启键鼠"
        );
        anyhow::ensure!(
            self.worker_permissions.readiness() == worker_permissions::Readiness::Ready,
            "请先重新检查本机键鼠权限，再明确确认本次开启"
        );
        anyhow::ensure!(
            !diagnostics || self.child.is_none(),
            "请先停止当前会话，再开启短时输入诊断"
        );
        if let Some(launch) = self.pending_routed.as_ref() {
            anyhow::ensure!(
                !diagnostics
                    && self.dialog == Some(Dialog::NativeStart)
                    && self.routed_start_available(),
                "请先结束当前操作，再重新确认分段发送"
            );
            launch.recheck(self)?;
            let command = launch.command(worker_executable()?, self.identity_dir());
            self.spawn_session(command, SessionMode::Native, true)?;
            self.pending_routed = None;
            return Ok(());
        }
        self.config.native = true;
        self.save_config()?;
        if self.child.is_some() {
            anyhow::ensure!(
                self.active_mode == Some(SessionMode::Communication),
                "请先停止当前会话"
            );
            self.stop();
            self.pending_start = Some(SessionMode::Native);
            Ok(())
        } else {
            self.start_mode_with_diagnostics(SessionMode::Native, diagnostics)
        }
    }
    fn revoke(&mut self) -> Result<()> {
        anyhow::ensure!(!self.resource_check_mode, "隔离资源检查不撤销或修改信任");
        anyhow::ensure!(self.instance_lock.is_some(), "另一窗口正在使用此数据目录");
        self.stop();
        self.stop_data_jobs();
        self.confirmed_fingerprint = None;
        self.connected = false;
        self.config.fingerprint = None;
        self.config.allow = false;
        self.config.shared_keyboard = false;
        self.config.pointer_handoff = false;
        self.config.native = false;
        self.config.pairing_receipt = None;
        let result = self
            .config_store
            .as_mut()
            .context("设置只读，设备信任撤销尚未持久保存")
            .and_then(|store| enrollment_store::commit(store, &self.config, None));
        if result.is_err() {
            self.enrollment_blocked =
                enrollment_store::ensure_idle(&self.dir.join("settings.json")).is_err();
            self.config_store = None;
        }
        result.context("保存设备信任撤销结果；未确认持久完成，请重新打开屏跃检查")
    }
    fn reset_settings(&mut self) -> Result<()> {
        anyhow::ensure!(!self.resource_check_mode, "隔离资源检查不重置设置");
        anyhow::ensure!(
            self.idle_writable() && !self.enrollment_blocked,
            "当前资料只读或仍有会话，原文件保留"
        );
        self.validate_pairing_receipt()?;
        let next = Config::default();
        self.stop_data_jobs();
        enrollment_store::commit(self.config_store.as_mut().context("设置只读")?, &next, None)?;
        self.config = next;
        self.confirmed_fingerprint = None;
        self.native_confirmation = false;
        self.pending_start = None;
        Ok(())
    }
    fn poll(&mut self) {
        if self.dialog != Some(Dialog::NativeStart) {
            self.pending_routed = None;
        }
        self.poll_layout();
        self.worker_permissions.poll();
        self.discovery.poll(
            !self.routed_active
                && self.child.is_some()
                && self.stopping.is_none()
                && self.config.listen,
        );
        let diagnostics_complete = if let Some(rx) = &self.events {
            loop {
                match rx.try_recv() {
                    Ok(line) => {
                        self.logs.push_back(line);
                        if self.logs.len() > 100 {
                            self.logs.pop_front();
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break false,
                    Err(mpsc::TryRecvError::Disconnected) => break true,
                }
            }
        } else {
            false
        };
        if diagnostics_complete {
            self.events = None;
        }
        if let Some(snapshot) = &self.worker_state {
            let (state, probe_passed) = snapshot.take();
            if snapshot.2.load(Ordering::Acquire) || snapshot.3.load(Ordering::Acquire) {
                self.switch_state = None;
            }
            if let Some((input, terminal)) = snapshot.take_input() {
                if self.child.is_some() {
                    self.input_terminal = terminal;
                    if input == WorkerInputState::RecoveryUnconfirmed {
                        self.recovery_blocked = true;
                        self.pending_start = None;
                    }
                    if self.stopping.is_none()
                        || matches!(
                            input,
                            WorkerInputState::Local
                                | WorkerInputState::Disabled
                                | WorkerInputState::RecoveryUnconfirmed
                        )
                    {
                        self.input_state = Some(input);
                    }
                }
            }
            if probe_passed {
                self.notice = "通信探针通过，未注入任何输入。".into();
            }
            if self.child.is_some() && self.stopping.is_none() {
                if state.is_some() {
                    self.waiting_for_peer = state == Some(WorkerState::WaitingForPeer);
                }
                match state {
                    Some(WorkerState::WaitingForPeer) => {
                        self.connected = false;
                        self.status = "等待另一台电脑就绪".into();
                    }
                    Some(WorkerState::PeerWaitExpired) => {
                        self.connected = false;
                        self.peer_wait_expired = true;
                        self.last_failure = true;
                        self.status = "本次等待已超时".into();
                    }
                    Some(WorkerState::Listening) => {
                        self.connected = false;
                        self.status = if self.routed_active {
                            "分段发送就绪"
                        } else {
                            "等待另一台连接"
                        }
                        .into();
                    }
                    Some(WorkerState::ProbePassed) => {
                        self.connected = false;
                        self.status = "探针通过".into();
                    }
                    Some(WorkerState::Reconnecting) => {
                        self.connected = false;
                        self.status = "正在重连可信设备".into();
                    }
                    Some(WorkerState::Disconnected) => {
                        self.connected = false;
                        self.status = "连接已断开".into();
                    }
                    Some(WorkerState::Authenticated) => {
                        self.connected = true;
                        self.status = "已通过身份验证".into();
                    }
                    Some(WorkerState::Stopped | WorkerState::Failed) => {
                        self.connected = false;
                        self.last_failure |= state == Some(WorkerState::Failed);
                        self.status = "工作进程已停止".into();
                    }
                    _ => (),
                }
            }
            // Authentication and its first switch record can arrive between
            // reads. Keep metadata until that connection is observed, rather
            // than consuming then discarding it while still showing offline.
            let visible = self.connected
                && self.child.is_some()
                && self.stopping.is_none()
                && !self.input_terminal
                && !snapshot.2.load(Ordering::Acquire)
                && !snapshot.3.load(Ordering::Acquire);
            if let Some(switch) = snapshot.take_switch(visible) {
                self.switch_state = Some(switch);
            }
        }
        if !self.connected || self.stopping.is_some() || self.input_terminal {
            self.switch_state = None;
        }
        if self
            .stopping
            .is_some_and(|started| started.elapsed() > Duration::from_secs(3))
        {
            self.mark_stop_timeout();
        }
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    self.connected = false;
                    self.waiting_for_peer = false;
                    self.switch_state = None;
                    self.last_failure |= !exit.success();
                    self.status = if exit.success() {
                        "离线".into()
                    } else {
                        format!("工作进程已退出：{exit}")
                    };
                    let native = self.active_mode == Some(SessionMode::Native);
                    if let Some(snapshot) = self.worker_state.as_ref() {
                        if !snapshot.2.load(Ordering::Acquire) {
                            self.status = if native {
                                "进程已退出，正在读取最终输入状态"
                            } else {
                                "进程已退出，正在读取最终通信状态"
                            }
                            .into();
                            return;
                        }
                        // The reader can publish its final probe result between
                        // the earlier snapshot read and this EOF observation.
                        let (last_state, probe_passed) = snapshot.take();
                        self.peer_wait_expired |= last_state == Some(WorkerState::PeerWaitExpired);
                        if probe_passed {
                            self.notice = "通信探针通过，未注入任何输入。".into();
                        }
                        if let Some((input, terminal)) = snapshot.take_input() {
                            self.input_terminal = terminal;
                            if input == WorkerInputState::RecoveryUnconfirmed {
                                self.recovery_blocked = true;
                            }
                            self.input_state = Some(input);
                        }
                    }
                    if self.events.is_some() {
                        self.status = "进程已退出，正在读取最终诊断".into();
                        return;
                    }
                    let clean = if native {
                        self.native_cleanup_reported()
                    } else {
                        exit.success()
                    };
                    if !clean && native {
                        self.recovery_blocked = true;
                        self.input_state = Some(WorkerInputState::RecoveryUnconfirmed);
                        self.notice = "工作进程已退出，输入恢复未确认。".into();
                    }
                    self.child = None;
                    self.layout_request = None;
                    self.layout_active = None;
                    self.active_mode = None;
                    self.routed_active = false;
                    self.stopping = None;
                    if clean && !self.recovery_blocked {
                        if let Some(mode) = self.pending_start.take() {
                            let result = self.start_mode(mode);
                            self.feedback(result, "键鼠会话正在启动，控制归属以工作进程报告为准");
                        }
                    } else {
                        self.pending_start = None;
                    }
                }
                Err(e) => {
                    self.notice = e.to_string();
                }
                _ => (),
            }
        }
    }
    fn feedback(&mut self, result: Result<()>, success: &str) {
        self.notice = match result {
            Ok(()) => success.into(),
            Err(e) => format!("操作未完成：{e:#}"),
        };
    }
}
impl App {
    fn native_exit_protected(&self) -> bool {
        !cfg!(target_os = "macos")
            || (self.application_menu_error.is_none()
                && self
                    .application_menu
                    .as_ref()
                    .is_some_and(|owner| owner.is_available()))
    }
    fn check_exit_protection(&mut self, ctx: &egui::Context) {
        if cfg!(target_os = "macos")
            && self.application_menu.is_some()
            && self.application_menu_error.is_none()
            && !self.native_exit_protected()
        {
            self.exit_protection_lost(ctx);
        }
    }
    fn exit_protection_lost(&mut self, ctx: &egui::Context) {
        self.application_menu_error = Some("应用退出入口发生变化".into());
        self.native_confirmation = false;
        self.pending_start = None;
        if self.active_mode == Some(SessionMode::Native) {
            self.stop();
        }
        self.show_window(ctx);
        self.notice = "退出恢复入口发生变化，已请求停止键鼠。请确认恢复状态并重新打开屏跃。".into();
    }
    fn request_activity_tick(&self, ctx: &egui::Context) {
        let background =
            self.window_hidden || ctx.input(|input| input.viewport().minimized.unwrap_or(false));
        if let Some(interval) = self.activity_tick_interval(background) {
            ctx.request_repaint_after(interval);
        }
    }
    /// Waiting indicators share this beat without scheduling their own timers.
    fn activity_tick_active(&self) -> bool {
        self.activity_tick_interval(false).is_some()
    }
    fn activity_tick_interval(&self, background: bool) -> Option<Duration> {
        let urgent = (self
            .worker_state
            .as_ref()
            .is_some_and(|snapshot| snapshot.2.load(Ordering::Acquire))
            && (self.child.is_some() || self.events.is_some()))
            || self.stopping.is_some()
            || self.pending_start.is_some()
            || self.layout_request.is_some()
            || self.discovery.needs_poll()
            || self.worker_permissions.needs_poll()
            || self.gesture_lab.needs_tick()
            || self.layout_report.is_some()
            || self.pairing_panel.needs_poll()
            || self.data_job_active();
        if urgent {
            return Some(Duration::from_millis(100));
        }
        // Stable communication wakes via worker output. Stable native input
        // still polls its worker, with a longer interval while in the background.
        (self.child.is_some() && self.active_mode == Some(SessionMode::Native))
            .then_some(Duration::from_millis(if background { 500 } else { 100 }))
    }
    #[cfg(any(windows, target_os = "macos"))]
    fn clipboard_job_active(&self) -> bool {
        self.clipboard_panel.is_active()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    fn clipboard_job_active(&self) -> bool {
        false
    }
    fn data_job_active(&self) -> bool {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        if self.audio_panel.is_active() {
            return true;
        }
        self.window_view.active() || self.file_panel.is_active() || self.clipboard_job_active()
    }
    fn stop_data_jobs(&mut self) {
        self.window_view.stop();
        let mut files = std::mem::take(&mut self.file_panel);
        files.stop(self);
        self.file_panel = files;
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        self.audio_panel.stop();
        #[cfg(any(windows, target_os = "macos"))]
        {
            let mut clipboard = std::mem::take(&mut self.clipboard_panel);
            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
            clipboard.cancel_handoff(self);
            clipboard.stop();
            self.clipboard_panel = clipboard;
        }
    }
    fn cancel_drop_handoffs(&mut self) {
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        {
            let mut files = std::mem::take(&mut self.file_panel);
            files.cancel_handoff(self);
            self.file_panel = files;
            let mut clipboard = std::mem::take(&mut self.clipboard_panel);
            clipboard.cancel_handoff(self);
            self.clipboard_panel = clipboard;
        }
    }
    fn show_window(&mut self, ctx: &egui::Context) {
        self.window_hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }
    fn sync_tray(&mut self, ctx: &egui::Context) {
        if !self.desktop_preferences.tray_enabled || self.instance_lock.is_none() {
            if self.window_hidden {
                self.show_window(ctx);
            }
            self.tray = None;
            self.process_tray_commands(ctx);
            return;
        }
        if self.tray.as_ref().is_some_and(|tray| tray.is_available()) {
            return;
        }
        self.tray = None;
        self.process_tray_commands(ctx);
        if self.close_requested || self.exit_confirmed {
            return;
        }
        if self.window_hidden {
            self.show_window(ctx);
        }
        match peerglide_platform::tray::create(self.tray_mailbox.clone()) {
            Ok(tray) => {
                self.tray = Some(tray);
            }
            Err(error) => {
                self.notice = format!("无法显示菜单栏／托盘：{error:#}。关闭窗口仍会停止并退出。");
            }
        }
    }
    fn set_desktop_preferences(
        &mut self,
        ctx: &egui::Context,
        preferences: DesktopPreferences,
    ) -> Result<()> {
        anyhow::ensure!(self.instance_lock.is_some(), "另一窗口正在使用此资料");
        self.desktop_store
            .as_mut()
            .context("桌面选项只读，原文件已保留")?
            .save(&preferences)?;
        let previous = self.desktop_preferences;
        self.desktop_preferences = preferences;
        if previous.reduce_motion != preferences.reduce_motion {
            motion::set_reduced(ctx, preferences.reduce_motion);
        }
        if previous.tray_enabled != preferences.tray_enabled
            || previous.close_to_tray != preferences.close_to_tray
        {
            self.sync_tray(ctx);
        }
        Ok(())
    }
    fn process_tray_commands(&mut self, ctx: &egui::Context) {
        let pending = self.tray_mailbox.take();
        if let Some(check) = self.resource_check.as_mut() {
            check.observe_tray(pending);
        }
        if pending.quit {
            if let Some(check) = self.quit_check.as_mut() {
                check.received_quit();
            }
            self.close_requested = true;
            self.stop();
            self.stop_data_jobs();
            if self.child.is_some() || self.recovery_blocked {
                self.show_window(ctx);
                self.dialog = Some(Dialog::Recovery);
            }
        } else {
            if pending.stop {
                self.stop();
            }
            if pending.show && !self.close_requested && !self.exit_confirmed {
                self.show_window(ctx);
            }
        }
    }
    fn process_window_close(&mut self, ctx: &egui::Context, tray_available: bool) {
        if self
            .quit_check
            .as_ref()
            .is_some_and(|check| !check.ready_to_close())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_requested = true;
            return;
        }
        if tray_available
            && self.desktop_preferences.tray_enabled
            && self.desktop_preferences.close_to_tray
            && !self.close_requested
            && !self.recovery_blocked
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.window_hidden = true;
            self.native_confirmation = false;
            self.screen_drag = None;
            self.gesture_lab.cancel();
        } else if self.child.is_some() || self.recovery_blocked || self.pairing_panel.needs_poll() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_requested = true;
            self.stop();
            self.dialog = Some(Dialog::Recovery);
            self.stop_data_jobs();
            self.show_window(ctx);
        } else if self.data_job_active() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_requested = true;
            self.stop_data_jobs();
        } else {
            self.exit_confirmed = true;
        }
    }
    fn logic_tick(&mut self, ctx: &egui::Context) {
        if let Some(check) = self.quit_check.as_mut() {
            let unsafe_context = self.child.is_some()
                || self.config.fingerprint.is_some()
                || self.config.native
                || self.config.allow
                || self.pending_start.is_some();
            let abort = check.tick(self.application_menu.as_ref(), unsafe_context);
            ctx.request_repaint_after(Duration::from_millis(50));
            if abort {
                self.close_requested = true;
                self.stop();
            }
        }
        self.check_exit_protection(ctx);
        // Close and tray Stop/Quit cancel queued upgrades before a worker exit
        // can start a successor, including when the window will hide.
        let window_close = ctx.input(|input| input.viewport().close_requested());
        if window_close {
            self.pending_start = None;
            self.native_confirmation = false;
        }
        self.process_tray_commands(ctx);
        self.poll();
        #[cfg(target_os = "macos")]
        self.worker_permissions.poll_permission(ctx);
        if let Some(remaining) = self.worker_permissions.expires_in() {
            ctx.request_repaint_after(remaining);
        }
        if self.worker_permissions.readiness() != worker_permissions::Readiness::Ready {
            self.native_confirmation = false;
        }
        if window_close || ctx.input(|input| !input.focused) {
            self.pairing_panel.cancel();
        }
        let mut pairing = std::mem::take(&mut self.pairing_panel);
        pairing.tick(self, ctx);
        self.pairing_open = pairing.blocks_actions();
        self.pairing_panel = pairing;
        #[cfg(any(windows, target_os = "macos"))]
        {
            let mut clipboard = std::mem::take(&mut self.clipboard_panel);
            clipboard.tick(self, ctx);
            self.clipboard_panel = clipboard;
        }
        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
        {
            let mut audio = std::mem::take(&mut self.audio_panel);
            audio.tick(self);
            self.audio_panel = audio;
        }
        let mut files = std::mem::take(&mut self.file_panel);
        files.tick(self, ctx);
        self.file_panel = files;
        if self.window_hidden && self.recovery_blocked {
            self.show_window(ctx);
            self.dialog = Some(Dialog::Recovery);
        }
        if ctx.input(|i| {
            !i.focused
                || i.events
                    .iter()
                    .any(|event| matches!(event, egui::Event::WindowFocused(false)))
                || i.viewport().minimized.unwrap_or(false)
                || i.viewport().occluded.unwrap_or(false)
        }) {
            self.gesture_lab.cancel();
            self.screen_drag = None;
            self.native_confirmation = false;
        }
        if window_close && !self.exit_confirmed {
            self.process_window_close(
                ctx,
                self.tray.as_ref().is_some_and(|tray| tray.is_available()),
            );
        }
        if let Some(mut check) = self.resource_check.take() {
            check.tick(self);
            if let Some(delay) = check.next_tick() {
                ctx.request_repaint_after(delay);
            }
            self.resource_check = Some(check);
        }
        if self.close_requested
            && self.child.is_none()
            && !self.recovery_blocked
            && !self.pairing_panel.needs_poll()
            && !self.data_job_active()
        {
            if self
                .quit_check
                .as_ref()
                .is_some_and(|check| !check.ready_to_close())
            {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
            if self
                .resource_check
                .as_ref()
                .is_some_and(|check| !check.finished())
            {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
            if let Some(check) = self.quit_check.take() {
                let no_input = self.active_mode.is_none()
                    && self.events.is_none()
                    && !self.config.native
                    && !self.config.allow
                    && self.config.fingerprint.is_none();
                if let Err(error) = check.finish(no_input, self.native_exit_protected()) {
                    self.notice = format!("退出检查回执写入失败：{error:#}");
                }
            }
            self.exit_confirmed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.request_activity_tick(ctx);
    }
}
impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.logic_tick(ctx);
        self.poll_window_view(ctx);
        #[cfg(any(windows, target_os = "macos"))]
        if !route_plan::projection_allowed(self) {
            self.route_plan.close_projection(ctx);
        }
        if !self.cursor_overlay_available() {
            self.cursor_overlay.clear(ctx);
        }
    }
    fn ui(&mut self, root: &mut egui::Ui, _: &mut eframe::Frame) {
        if self.cursor_overlay.visible() {
            root.painter()
                .rect_filled(root.max_rect(), 0.0, cursor_overlay::root_background());
        }
        self.desktop(root);
        #[cfg(any(windows, target_os = "macos"))]
        {
            let mut plan = std::mem::take(&mut self.route_plan);
            plan.projection_ui(self, root.ctx());
            self.route_plan = plan;
        }
        if self.cursor_overlay_available() {
            self.cursor_overlay.ui(
                root.ctx(),
                self.desktop_preferences.cursor_trail && !self.desktop_preferences.reduce_motion,
            );
        } else {
            self.cursor_overlay.clear(root.ctx());
        }
        // UI actions may start work after logic ran for this frame. Schedule
        // its first poll even if the app was completely idle before the click.
        self.request_activity_tick(root.ctx());
    }
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        if self.cursor_overlay.visible() {
            [0.0; 4]
        } else {
            cursor_overlay::root_background().to_normalized_gamma_f32()
        }
    }
}

impl App {
    fn cursor_overlay_available(&self) -> bool {
        cursor_overlay::SUPPORTED
            && !self.window_hidden
            && !self.close_requested
            && !self.exit_confirmed
            && self.stopping.is_none()
            && !self.recovery_blocked
            && !self.resource_check_mode
            && !self.quit_check_mode
            && self.layout_report.is_none()
            && matches!(
                self.input_state,
                None | Some(WorkerInputState::Local | WorkerInputState::Disabled)
            )
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.stop_data_jobs();
        self.stop();
        if let Some(child) = &mut self.child {
            for _ in 0..40 {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
fn validate_layout_report_profile(options: &Options) -> Result<()> {
    if options.ui_layout_report.is_none() || options.gesture_lab {
        return Ok(());
    }
    let directory = options
        .data_dir
        .as_deref()
        .context("UI几何检查需要显式隔离目录")?;
    match std::fs::read_dir(directory) {
        Ok(mut entries) => {
            anyhow::ensure!(entries.next().is_none(), "普通UI几何检查需要全新空目录");
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error).context("无法检查UI几何隔离目录"),
    }
    Ok(())
}
fn main() -> eframe::Result<()> {
    let options = Options::parse();
    if let Err(error) = validate_layout_report_profile(&options) {
        eprintln!("UI几何检查无法开始：{error:#}");
        std::process::exit(2);
    }
    let resource_check = options
        .ci_resource_spec
        .as_ref()
        .map(|spec| {
            resource_check::Check::prepare(
                options
                    .data_dir
                    .as_deref()
                    .expect("clap requires an isolated directory"),
                spec,
                std::env::var("CI").is_ok_and(|value| value == "true" || value == "1"),
            )
        })
        .transpose()
        .unwrap_or_else(|error| {
            eprintln!("资源检查无法开始：{error:#}");
            std::process::exit(2);
        });
    let quit_check = options
        .macos_quit_check_report
        .as_ref()
        .map(|report| {
            quit_check::Check::prepare(
                options
                    .data_dir
                    .as_deref()
                    .expect("clap requires an isolated directory"),
                report,
            )
        })
        .transpose()
        .unwrap_or_else(|error| {
            eprintln!("退出检查无法开始：{error:#}");
            std::process::exit(2);
        });
    let dir = options.data_dir.unwrap_or_else(default_data_dir);
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // The Mac GL context is shared by the main window and overlays.
            .with_transparent(cfg!(target_os = "macos"))
            .with_icon(app_icon::icon())
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([920.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Linko / 屏跃",
        native_options,
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Transparent(false));
            let mut app = App::new(cc, dir);
            app.quit_check_mode = quit_check.is_some();
            app.quit_check = quit_check;
            if let Some(mut check) = resource_check {
                if let Err(error) = check.setup(&mut app) {
                    eprintln!("资源检查无法初始化：{error:#}");
                    std::process::exit(2);
                }
                app.sync_tray(&cc.egui_ctx);
                check.listen_stdin(app.wake_ui.clone());
                app.resource_check = Some(check);
            }
            if options.gesture_lab {
                app.page = Page::GestureLab;
                app.mouse_tab = MouseTab::Practice;
                app.recording_mode = true;
                app.gesture_lab.set_export_open(true);
            }
            app.layout_report = options.ui_layout_report;
            Ok(Box::new(app))
        }),
    )
}

fn default_data_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA unavailable"))
            .join("PeerGlide")
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME").expect("user directory unavailable"))
            .join("Library/Application Support/PeerGlide")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").expect("user directory unavailable"))
                    .join(".local/share")
            })
            .join("peerglide")
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;

#[cfg(test)]
mod lifecycle_tests {
    fn set_state(app: &mut App, state: WorkerState) {
        app.worker_state
            .get_or_insert_with(|| Arc::new(WorkerSnapshot::default()))
            .publish(state);
    }
    fn count_activity_ticks(ctx: &egui::Context) -> Arc<std::sync::atomic::AtomicUsize> {
        let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = ticks.clone();
        ctx.set_request_repaint_callback(move |request| {
            if request.delay == Duration::from_millis(100) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        });
        ticks
    }
    fn logic_frames(app: &mut App, ctx: &egui::Context, occluded: bool) {
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .occluded = Some(occluded);
        for _ in 0..4 {
            let _ = ctx.run_logic(&input, |ctx| app.logic_tick(ctx));
        }
    }
    pub(super) fn managed_child() -> Result<Child> {
        Ok(Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "lifecycle_tests::managed_test_child",
                "--nocapture",
            ])
            .env("PEERGLIDE_GUI_LIFECYCLE_HELPER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?)
    }
    #[test]
    fn tray_close_requires_user_choice_and_a_live_recovery_entry() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.child = Some(managed_child()?);
        app.active_mode = Some(SessionMode::Communication);
        app.desktop_preferences.tray_enabled = true;
        app.desktop_preferences.close_to_tray = true;
        let ctx = egui::Context::default();
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            app.process_window_close(ctx, true);
        });
        assert!(app.window_hidden && app.stopping.is_none() && !app.close_requested);
        assert!(app.child.is_some());
        app.tray_mailbox
            .post(peerglide_platform::tray::Command::Show);
        logic_frames(&mut app, &ctx, false);
        assert!(!app.window_hidden && app.stopping.is_none());
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            app.process_window_close(ctx, false);
        });
        assert!(app.close_requested && !app.window_hidden);
        assert!(app.stopping.is_some() || app.child.is_none());
        Ok(())
    }
    #[test]
    fn window_close_cancels_the_upgrade_before_reaping_a_clean_worker() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let mut child = managed_child()?;
        child.stdin.as_mut().unwrap().write_all(b"stop\n")?;
        assert!(child.wait()?.success());
        app.child = Some(child);
        app.active_mode = Some(SessionMode::Communication);
        app.pending_start = Some(SessionMode::Native);
        app.native_confirmation = true;
        app.notice = "已有操作结果".into();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        let ctx = egui::Context::default();
        let _ = ctx.run_logic(&input, |ctx| app.logic_tick(ctx));
        assert!(app.exit_confirmed && app.child.is_none());
        assert!(!app.native_confirmation && app.pending_start.is_none());
        assert_eq!(app.notice, "已有操作结果");
        drop(app);
        fixture.close()?;
        Ok(())
    }

    #[test]
    fn tray_quit_cancels_upgrade_before_poll_and_unknown_cleanup_reveals_window() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.child = Some(managed_child()?);
        app.active_mode = Some(SessionMode::Communication);
        app.pending_start = Some(SessionMode::Native);
        app.window_hidden = true;
        app.tray_mailbox
            .post(peerglide_platform::tray::Command::Show);
        app.tray_mailbox
            .post(peerglide_platform::tray::Command::Quit);
        let ctx = egui::Context::default();
        logic_frames(&mut app, &ctx, true);
        assert!(app.close_requested && !app.window_hidden);
        assert!(app.pending_start.is_none());
        assert!(app.stopping.is_some() || app.child.is_none());
        assert_ne!(app.active_mode, Some(SessionMode::Native));
        app.recovery_blocked = true;
        app.window_hidden = true;
        app.exit_confirmed = false;
        logic_frames(&mut app, &ctx, true);
        assert!(!app.window_hidden && !app.exit_confirmed);
        assert_eq!(app.dialog, Some(Dialog::Recovery));
        Ok(())
    }
    #[test]
    fn removing_or_rebuilding_tray_consumes_late_stop_and_quit_intents() -> Result<()> {
        for enabled in [false, true] {
            let fixture = super::tests::Fixture::new()?;
            let mut app = App::load(fixture.path.clone());
            app.child = Some(managed_child()?);
            app.active_mode = Some(SessionMode::Communication);
            app.pending_start = Some(SessionMode::Native);
            app.desktop_preferences.tray_enabled = enabled;
            app.tray_mailbox
                .post(peerglide_platform::tray::Command::Stop);
            app.tray_mailbox
                .post(peerglide_platform::tray::Command::Quit);
            let ctx = egui::Context::default();
            let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.sync_tray(ctx));
            assert!(app.close_requested && app.pending_start.is_none());
            assert!(app.stopping.is_some());
            assert!(app.tray.is_none());
            assert!(!app.tray_mailbox.take().quit);
        }
        Ok(())
    }
    #[test]
    fn application_menu_handle_survives_tray_disable_and_quit_preempts_upgrade() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let handle = app.tray_mailbox.clone();
        let ctx = egui::Context::default();
        app.desktop_preferences.tray_enabled = false;
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.sync_tray(ctx));
        assert!(Arc::ptr_eq(&handle, &app.tray_mailbox));
        app.window_hidden = true;
        handle.post(peerglide_platform::tray::Command::Show);
        logic_frames(&mut app, &ctx, false);
        assert!(!app.window_hidden);
        app.child = Some(managed_child()?);
        app.active_mode = Some(SessionMode::Communication);
        app.pending_start = Some(SessionMode::Native);
        app.desktop_preferences.close_to_tray = true;
        handle.post(peerglide_platform::tray::Command::Quit);
        logic_frames(&mut app, &ctx, true);
        assert!(app.close_requested && app.pending_start.is_none());
        assert!(app.stopping.is_some() || app.child.is_none());
        assert_ne!(app.active_mode, Some(SessionMode::Native));
        assert!(Arc::ptr_eq(&handle, &app.tray_mailbox));
        Ok(())
    }
    #[test]
    fn lost_exit_protection_stops_owned_helper_and_never_fakes_recovery() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        // UI-state fixture only: helper reads Stop; no capture/injection exists.
        app.child = Some(managed_child()?);
        app.active_mode = Some(SessionMode::Native);
        app.pending_start = Some(SessionMode::Native);
        app.native_confirmation = true;
        app.window_hidden = true;
        let ctx = egui::Context::default();
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            app.exit_protection_lost(ctx)
        });
        assert!(!app.window_hidden && !app.native_confirmation && app.pending_start.is_none());
        assert!(app.application_menu_error.is_some() && app.stopping.is_some());
        app.recovery_blocked = true;
        app.tray_mailbox
            .post(peerglide_platform::tray::Command::Quit);
        logic_frames(&mut app, &ctx, true);
        assert!(!app.exit_confirmed && !app.window_hidden);
        assert_eq!(app.dialog, Some(Dialog::Recovery));
        Ok(())
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn missing_exit_owner_blocks_native_before_writing_preferences_or_spawning() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.native_confirmation = true;
        assert!(app
            .request_native()
            .unwrap_err()
            .to_string()
            .contains("退出恢复入口"));
        assert!(!app.native_confirmation && !app.config.native && app.child.is_none());
        assert!(!fixture.path.join("settings.json").exists());
        let error = app.start_mode(SessionMode::Native).unwrap_err();
        assert!(error.to_string().contains("退出恢复入口"));
        assert!(!fixture.path.join("identity").exists());
        Ok(())
    }
    #[test]
    fn isolated_quit_check_cannot_save_or_start_any_device_session() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.quit_check_mode = true;
        app.native_confirmation = true;
        assert!(app
            .request_native()
            .unwrap_err()
            .to_string()
            .contains("隔离退出检查"));
        for mode in [
            SessionMode::Communication,
            SessionMode::Native,
            SessionMode::Probe,
        ] {
            assert!(app
                .start_mode(mode)
                .unwrap_err()
                .to_string()
                .contains("隔离退出检查"));
        }
        assert!(app.save_config().is_err());
        assert!(!app.native_confirmation && !app.config.native && app.child.is_none());
        assert!(
            !fixture.path.join("settings.json").exists() && !fixture.path.join("identity").exists()
        );
        assert!(Options::try_parse_from([
            "peerglide-gui",
            "--macos-quit-check-report",
            "unused.json"
        ])
        .is_err());
        Ok(())
    }
    #[test]
    fn hidden_window_cancels_layout_and_uncommitted_consent_without_saving() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let original = app.config.edge.clone();
        app.native_confirmation = true;
        app.screen_drag = Some((Vec2::ZERO, egui::pos2(10.0, 10.0), egui::Rect::EVERYTHING));
        let ctx = egui::Context::default();
        logic_frames(&mut app, &ctx, true);
        assert!(app.screen_drag.is_none());
        assert!(!app.native_confirmation);
        assert_eq!(app.config.edge, original);
        assert!(!app.dir.join("settings.json").exists());
        assert!(app.child.is_none());
        app.native_confirmation = true;
        let input = egui::RawInput {
            focused: true,
            events: vec![
                egui::Event::WindowFocused(false),
                egui::Event::WindowFocused(true),
            ],
            ..Default::default()
        };
        let _ = ctx.run_logic(&input, |ctx| app.logic_tick(ctx));
        assert!(!app.native_confirmation);
        Ok(())
    }
    #[test]
    fn file_reservation_control_records_stay_out_of_diagnostics() -> Result<()> {
        use peerglide_protocol::file_drop_ipc::{Event, State};
        let (send, receive) = mpsc::sync_channel(4);
        let text = format!(
            "{}\nregular diagnostic\n",
            Event::new(1, 2, State::Claimed, Some(7)).line()
        );
        read_worker_output(
            std::io::Cursor::new(text),
            Arc::new(WorkerSnapshot::default()),
            send,
            Arc::new(|| {}),
        );
        assert_eq!(receive.try_recv()?, "regular diagnostic");
        assert!(receive.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn worker_peer_address_is_local_only_and_expires_on_disconnect() -> Result<()> {
        let snapshot = Arc::new(WorkerSnapshot::default());
        let event = WorkerPeerAddress::new("192.0.2.7:45671".parse()?).unwrap();
        let disconnect = serde_json::to_string(&WorkerEvent::new(WorkerState::Disconnected))?;
        let (tx, rx) = mpsc::sync_channel(4);
        let output = format!(
            "{}\n{disconnect}\n{}invalid\nnotification\n",
            event.line(),
            WorkerPeerAddress::PREFIX
        );
        read_worker_output(
            std::io::Cursor::new(output),
            Arc::clone(&snapshot),
            tx,
            Arc::new(|| {}),
        );
        assert!(snapshot.peer_address().is_none());
        assert_eq!(rx.try_recv()?, "notification");
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        Ok(())
    }

    #[test]
    fn output_wakes_ui_despite_full_diagnostics_and_eof_preserves_terminal_state() -> Result<()> {
        let snapshot = Arc::new(WorkerSnapshot::default());
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send("already queued".into())?;
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = wakes.clone();
        let text = format!(
            "{}\n{}\nignored diagnostic\n",
            serde_json::to_string(&WorkerEvent::new(WorkerState::Authenticated))?,
            WorkerInputEvent::new_terminal(WorkerInputState::Disabled)
                .unwrap()
                .line()
        );
        read_worker_output(
            std::io::Cursor::new(text),
            snapshot.clone(),
            tx,
            Arc::new(move || {
                observed.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            4,
            "output or EOF failed to wake GUI"
        );
        assert!(snapshot.2.load(Ordering::Acquire));
        assert!(!snapshot.3.load(Ordering::Acquire));
        assert_eq!(snapshot.take(), (Some(WorkerState::Authenticated), false));
        assert_eq!(
            snapshot.take_input(),
            Some((WorkerInputState::Disabled, true))
        );
        assert_eq!(rx.try_recv()?, "already queued");
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        Ok(())
    }
    #[test]
    fn oversized_output_keeps_cleanup_unconfirmed_and_preserves_terminal() -> Result<()> {
        let terminal = WorkerInputEvent::new_terminal(WorkerInputState::Disabled)
            .unwrap()
            .line();
        let source = format!(
            "{terminal}{}\n{terminal}\n",
            " ".repeat(worker_output::MAX_LINE_BYTES)
        );
        let snapshot = Arc::new(WorkerSnapshot::default());
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send("queue already full".into())?;
        read_worker_output(
            BufReader::with_capacity(17, std::io::Cursor::new(source)),
            snapshot.clone(),
            tx,
            Arc::new(|| {}),
        );
        assert!(snapshot.2.load(Ordering::Acquire) && snapshot.3.load(Ordering::Acquire));
        assert_eq!(
            snapshot.take_input(),
            Some((WorkerInputState::Disabled, true))
        );
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.worker_state = Some(snapshot);
        app.input_terminal = true;
        app.input_state = Some(WorkerInputState::Disabled);
        assert!(!app.native_cleanup_reported());
        assert_eq!(rx.try_recv()?, "queue already full");
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn malformed_stdout_is_drained_without_certifying_cleanup() {
        let mut source = b"\xff\n".to_vec();
        source.extend_from_slice(
            WorkerInputEvent::new_terminal(WorkerInputState::Disabled)
                .unwrap()
                .line()
                .as_bytes(),
        );
        let snapshot = Arc::new(WorkerSnapshot::default());
        let (tx, _rx) = mpsc::sync_channel(1);
        read_worker_output(
            std::io::Cursor::new(source),
            snapshot.clone(),
            tx,
            Arc::new(|| {}),
        );
        assert!(snapshot.2.load(Ordering::Acquire) && snapshot.3.load(Ordering::Acquire));
        assert_eq!(
            snapshot.take_input(),
            Some((WorkerInputState::Disabled, true))
        );
    }
    #[test]
    fn oversized_stderr_is_redacted_and_following_diagnostics_are_drained() -> Result<()> {
        let mut source = format!(
            "{}\n",
            "oversized fixture text".repeat(worker_output::MAX_LINE_BYTES)
        )
        .into_bytes();
        source.extend_from_slice(b"\xff\nfinal diagnostic\n");
        let (tx, rx) = mpsc::sync_channel(3);
        read_worker_diagnostics(
            BufReader::with_capacity(13, std::io::Cursor::new(source)),
            tx,
            &Mutex::default(),
            Arc::new(|| {}),
        );
        assert_eq!(rx.try_recv()?, "工作进程诊断超过限制，已省略该行。");
        assert_eq!(rx.try_recv()?, "工作进程诊断编码无效，已省略该行。");
        assert_eq!(rx.try_recv()?, "final diagnostic");
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        Ok(())
    }
    #[test]
    fn latest_input_summary_survives_a_full_diagnostic_queue() -> Result<()> {
        use peerglide_platform::input_diagnostics::{Count, InputDiagnostics, Phase};

        let counters = InputDiagnostics::default();
        let earlier = counters.snapshot(Phase::Sample).to_string();
        counters.increment(Count::Captured);
        let terminal = counters.snapshot(Phase::End).to_string();
        let stderr = format!("normal line\n{earlier}\n{terminal}\n{earlier} invalid=1\n");
        let (tx, rx) = mpsc::sync_channel(1);
        let summary = Mutex::default();
        read_worker_diagnostics(std::io::Cursor::new(stderr), tx, &summary, Arc::new(|| {}));
        assert_eq!(rx.try_recv()?, "normal line");
        assert_eq!(
            summary.into_inner().unwrap().summary.as_deref(),
            Some(terminal.as_str())
        );
        Ok(())
    }

    #[test]
    fn per_second_and_peer_diagnostics_are_stored_without_filling_the_log() -> Result<()> {
        use peerglide_platform::input_diagnostics::{HeldCause, InputDiagnostics, PEER_PREFIX};
        let counters = InputDiagnostics::default();
        let sample = counters.held_report(HeldCause::Sample, 0, false, false);
        let event = counters.held_report(HeldCause::DenyBusy, 1, false, false);
        let stderr = format!("{sample}\n{PEER_PREFIX}{sample}\n{event}\nnormal line\n");
        let (tx, rx) = mpsc::sync_channel(4);
        let summary = Mutex::default();
        read_worker_diagnostics(std::io::Cursor::new(stderr), tx, &summary, Arc::new(|| {}));
        assert_eq!(rx.try_recv()?, event.to_string());
        assert_eq!(rx.try_recv()?, "normal line");
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        let latest = summary.into_inner().unwrap();
        assert_eq!(latest.held, Some(sample.to_string()));
        assert_eq!(latest.peer_held, Some(sample.to_string()));
        assert_eq!(latest.events, [event.to_string()]);
        Ok(())
    }

    #[test]
    fn new_session_does_not_inherit_the_previous_workers_input_summary() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let previous = Arc::clone(&app.input_summary);
        previous.lock().unwrap().summary = Some("previous worker summary".into());

        let mut command = Command::new(std::env::current_exe()?);
        command
            .args([
                "--exact",
                "lifecycle_tests::managed_test_child",
                "--nocapture",
            ])
            .env("PEERGLIDE_GUI_LIFECYCLE_HELPER", "1");
        app.spawn_session(command, SessionMode::Communication, false)?;
        // An earlier pipe reader may still hold its Arc when the next worker starts.
        previous.lock().unwrap().summary = Some("late previous worker summary".into());
        let latest = app.input_summary.lock().unwrap().summary.clone();

        let mut child = app.child.take().unwrap();
        drop(child.stdin.take());
        assert!(child.wait()?.success());
        assert_eq!(latest, None);
        drop(app);
        fixture.close()
    }

    #[test]
    fn output_read_error_still_finishes_and_wakes_reaping() {
        struct ReadFailure;
        impl std::io::Read for ReadFailure {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("synthetic read failure"))
            }
        }
        let snapshot = Arc::new(WorkerSnapshot::default());
        let (tx, rx) = mpsc::sync_channel(1);
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = wakes.clone();
        read_worker_output(
            BufReader::new(ReadFailure),
            snapshot.clone(),
            tx,
            Arc::new(move || {
                observed.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert!(snapshot.2.load(Ordering::Acquire) && snapshot.3.load(Ordering::Acquire));
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }
    #[test]
    fn communication_sleeps_but_native_eof_and_stop_keep_ticking() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let ctx = egui::Context::default();
        let ticks = count_activity_ticks(&ctx);
        logic_frames(&mut app, &ctx, false);
        assert_eq!(
            ticks.load(Ordering::SeqCst),
            0,
            "idle GUI retained its 10Hz clock"
        );
        app.child = Some(managed_child()?);
        app.active_mode = Some(SessionMode::Communication);
        logic_frames(&mut app, &ctx, true);
        assert_eq!(
            ticks.load(Ordering::SeqCst),
            0,
            "communication retained its 10Hz clock"
        );
        app.active_mode = Some(SessionMode::Native);
        logic_frames(&mut app, &ctx, true);
        assert!(
            ticks.load(Ordering::SeqCst) > 0,
            "native health polling stopped"
        );
        app.active_mode = Some(SessionMode::Communication);
        let snapshot = Arc::new(WorkerSnapshot::default());
        snapshot.2.store(true, Ordering::Release);
        app.worker_state = Some(snapshot);
        let before_eof = ticks.load(Ordering::SeqCst);
        logic_frames(&mut app, &ctx, true);
        assert!(
            ticks.load(Ordering::SeqCst) > before_eof,
            "EOF reaping was starved"
        );
        app.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.child.is_some() && Instant::now() < deadline {
            logic_frames(&mut app, &ctx, true);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.child.is_none(), "cooperative stop was starved");
        assert!(!app.recovery_blocked);
        let settled = ticks.load(Ordering::SeqCst);
        logic_frames(&mut app, &ctx, true);
        assert_eq!(
            ticks.load(Ordering::SeqCst),
            settled,
            "finished work retained periodic polling"
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn stable_hidden_native_checks_slow_down_but_stop_and_eof_stay_urgent() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.child = Some(managed_child()?);
        app.active_mode = Some(SessionMode::Native);
        assert_eq!(
            app.activity_tick_interval(false),
            Some(Duration::from_millis(100))
        );
        assert_eq!(
            app.activity_tick_interval(true),
            Some(Duration::from_millis(500))
        );

        let snapshot = Arc::new(WorkerSnapshot::default());
        snapshot.2.store(true, Ordering::Release);
        app.worker_state = Some(snapshot);
        assert_eq!(
            app.activity_tick_interval(true),
            Some(Duration::from_millis(100))
        );
        app.worker_state = None;
        app.stop();
        assert_eq!(
            app.activity_tick_interval(true),
            Some(Duration::from_millis(100))
        );
        drop(app);
        fixture.close()
    }

    #[test]
    fn hidden_close_cancels_window_exit_until_cooperative_worker_stop() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.child = Some(managed_child()?);
        app.active_mode = Some(SessionMode::Communication);
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.occluded = Some(true);
        viewport.events.push(egui::ViewportEvent::Close);
        let output = ctx.run_logic(&input, |ctx| app.logic_tick(ctx));
        assert!(output
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|commands| commands.contains(&egui::ViewportCommand::CancelClose)));
        assert!(app.close_requested && app.stopping.is_some());
        assert!(!app.exit_confirmed);
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .clear();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut close_sent = false;
        while app.child.is_some() && Instant::now() < deadline {
            let output = ctx.run_logic(&input, |ctx| app.logic_tick(ctx));
            close_sent |= output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|commands| commands.contains(&egui::ViewportCommand::Close));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.child.is_none() && app.exit_confirmed && close_sent);
        assert!(!app.recovery_blocked);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn hidden_close_preserves_unconfirmed_recovery_without_claiming_exit() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.recovery_blocked = true;
        app.input_state = Some(WorkerInputState::RecoveryUnconfirmed);
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.occluded = Some(true);
        viewport.events.push(egui::ViewportEvent::Close);
        let output = ctx.run_logic(&input, |ctx| app.logic_tick(ctx));
        assert!(output
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|commands| commands.contains(&egui::ViewportCommand::CancelClose)));
        assert!(app.close_requested && !app.exit_confirmed && app.recovery_blocked);
        assert!(app.dialog == Some(Dialog::Recovery));
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn late_diagnostics_finish_before_exit_and_idle_timer_settles() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let mut child = managed_child()?;
        child.stdin.as_mut().unwrap().write_all(b"stop\n")?;
        assert!(child.wait()?.success());
        app.child = Some(child);
        app.active_mode = Some(SessionMode::Communication);
        let (tx, rx) = mpsc::sync_channel(2);
        // Real stdout EOF can precede stderr's final diagnostic and disconnect.
        let snapshot = Arc::new(WorkerSnapshot::default());
        read_worker_output(
            std::io::Cursor::new(Vec::<u8>::new()),
            snapshot.clone(),
            tx.clone(),
            Arc::new(|| {}),
        );
        app.worker_state = Some(snapshot);
        app.events = Some(rx);
        let ctx = egui::Context::default();
        let ticks = count_activity_ticks(&ctx);
        logic_frames(&mut app, &ctx, true);
        assert!(app.child.is_some() && ticks.load(Ordering::SeqCst) > 0);
        tx.send("final diagnostic fixture".into())?;
        drop(tx);
        logic_frames(&mut app, &ctx, true);
        assert!(app.child.is_none() && app.events.is_none());
        assert_eq!(
            app.logs.back().map(String::as_str),
            Some("final diagnostic fixture")
        );
        let settled = ticks.load(Ordering::SeqCst);
        logic_frames(&mut app, &ctx, true);
        assert_eq!(ticks.load(Ordering::SeqCst), settled);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn communication_exit_waits_for_its_final_probe_report_before_becoming_idle() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let mut child = managed_child()?;
        child.stdin.as_mut().unwrap().write_all(b"stop\n")?;
        assert!(child.wait()?.success());
        app.child = Some(child);
        app.active_mode = Some(SessionMode::Probe);
        let snapshot = Arc::new(WorkerSnapshot::default());
        app.worker_state = Some(snapshot.clone());
        app.poll();
        assert!(
            app.child.is_some(),
            "exited process discarded pending stdout state"
        );
        snapshot.publish(WorkerState::ProbePassed);
        snapshot.publish_input(WorkerInputState::Disabled, true);
        snapshot.2.store(true, Ordering::Release);
        app.poll();
        assert!(app.child.is_none());
        assert!(app.notice.contains("通信探针通过"));
        assert_eq!(app.input_state, Some(WorkerInputState::Disabled));
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn coalescing_keeps_latest_state_and_completed_probe() {
        let snapshot = WorkerSnapshot::default();
        snapshot.publish(WorkerState::Authenticated);
        for _ in 0..10000 {
            snapshot.publish(WorkerState::Listening);
            snapshot.publish(WorkerState::Reconnecting);
        }
        snapshot.publish(WorkerState::Disconnected);
        assert_eq!(snapshot.take(), (Some(WorkerState::Disconnected), false));
        snapshot.publish(WorkerState::ProbePassed);
        snapshot.publish(WorkerState::Stopped);
        assert_eq!(snapshot.take(), (Some(WorkerState::Stopped), true));
        assert_eq!(snapshot.take(), (None, false));
    }
    #[test]
    fn gui_startup_wait_is_explicit_per_run_and_never_inherited_by_probe_or_reconnect() -> Result<()>
    {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        for (listen, reconnect, mode, expected) in [
            (false, false, SessionMode::Communication, true),
            (false, false, SessionMode::Native, true),
            (false, false, SessionMode::Probe, false),
            (true, false, SessionMode::Native, false),
            (false, true, SessionMode::Native, false),
        ] {
            app.config.listen = listen;
            app.config.reconnect = reconnect;
            let command = app.worker_command(
                PathBuf::from("not-executed"),
                PathBuf::from("public-test.der"),
                mode,
                false,
                ("test-local", "test-peer"),
            );
            let args: Vec<_> = command.get_args().collect();
            let position = args.iter().position(|arg| *arg == "--wait-for-peer-secs");
            assert_eq!(position.is_some(), expected);
            if let Some(position) = position {
                assert_eq!(args[position + 1], "60");
            }
            assert_eq!(
                args.iter().any(|arg| *arg == "--reconnect"),
                reconnect && mode != SessionMode::Probe
            );
        }
        assert!(app.child.is_none() && !app.dir.join("settings.json").exists());
        Ok(())
    }
    #[test]
    fn gui_worker_binds_for_both_peer_address_families() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        for (listen, address, expected) in [
            (false, "192.0.2.2:24870", "0.0.0.0:0"),
            (false, "[fe80::2%4]:24870", "[::]:0"),
            (true, "", "--listen-dual-stack"),
        ] {
            app.config.listen = listen;
            app.config.address = address.into();
            let command = app.worker_command(
                PathBuf::from("not-executed"),
                PathBuf::from("public-test.der"),
                SessionMode::Communication,
                false,
                ("test-local", "test-peer"),
            );
            assert!(command.get_args().any(|arg| arg == expected));
        }
        drop(app);
        fixture.close()
    }
    #[test]
    fn switch_observation_coalesces_and_cannot_survive_a_reconnect_or_new_child() {
        let snapshot = WorkerSnapshot::default();
        for _ in 0..10000 {
            snapshot.publish_switch(WorkerSwitchState::Pending);
            snapshot.publish_switch(WorkerSwitchState::Denied);
        }
        snapshot.publish_switch(WorkerSwitchState::TimedOut);
        assert_eq!(
            snapshot.take_switch(true),
            Some(WorkerSwitchState::TimedOut)
        );
        snapshot.publish_switch(WorkerSwitchState::Denied);
        snapshot.publish(WorkerState::Disconnected);
        snapshot.publish(WorkerState::Listening);
        snapshot.publish(WorkerState::Authenticated);
        assert_eq!(snapshot.take_switch(true), Some(WorkerSwitchState::Idle));
        assert_eq!(WorkerSnapshot::default().take_switch(true), None);
        assert_eq!(snapshot.take_switch(true), None);
    }
    #[test]
    fn switch_arriving_between_connection_reads_is_not_lost_while_offline() {
        let snapshot = WorkerSnapshot::default();
        let (state, _) = snapshot.take();
        assert_eq!(state, None);
        snapshot.publish(WorkerState::Authenticated);
        snapshot.publish_switch(WorkerSwitchState::PeerUnavailable);
        assert_eq!(snapshot.take_switch(false), None);
        assert_eq!(snapshot.take().0, Some(WorkerState::Authenticated));
        assert_eq!(
            snapshot.take_switch(true),
            Some(WorkerSwitchState::PeerUnavailable)
        );
    }

    use super::*;
    #[test]
    fn revoke_clears_grants_and_stale_diagnostics_cannot_authenticate() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.config.fingerprint = Some("test".into());
        app.config.allow = true;
        app.revoke()?;
        assert!(app.config.fingerprint.is_none());
        assert!(!app.config.allow);
        let loaded = App::load(fixture.path.clone());
        assert!(loaded.config.fingerprint.is_none());
        assert!(!loaded.config.allow);
        drop(loaded);
        let (tx, rx) = mpsc::sync_channel(128);
        app.events = Some(rx);
        tx.send("Authenticated peer connected".into())?;
        drop(tx);
        app.poll();
        assert!(!app.connected);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn revocation_persistence_failure_is_reported() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.config.fingerprint = Some("test".into());
        app.config.allow = true;
        std::fs::create_dir(fixture.path.join("settings.json"))?;
        assert!(app.revoke().unwrap_err().to_string().contains("信任撤销"));
        assert!(!app.config.allow);
        assert!(app.config.fingerprint.is_none());
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn managed_test_child() -> Result<()> {
        if std::env::var_os("PEERGLIDE_GUI_LIFECYCLE_HELPER").is_some() {
            let mut command = String::new();
            std::io::stdin().read_line(&mut command)?;
        }
        Ok(())
    }
    #[test]
    fn retrying_child_cannot_remain_connected_or_override_stop() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        // Enrolled presentation fixture only; this child never authenticates a peer.
        app.config.fingerprint = Some("lifecycle-presentation-only".into());
        app.child = Some(
            Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "lifecycle_tests::managed_test_child",
                    "--nocapture",
                ])
                .env("PEERGLIDE_GUI_LIFECYCLE_HELPER", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send("queued diagnostic".into())?;
        assert!(tx.try_send("dropped diagnostic".into()).is_err());
        drop(tx);
        app.events = Some(rx);
        app.connected = true;
        set_state(&mut app, WorkerState::Authenticated);
        set_state(&mut app, WorkerState::Disconnected);
        set_state(&mut app, WorkerState::Reconnecting);
        set_state(&mut app, WorkerState::Listening);
        app.poll();
        assert!(!app.connected);
        assert_eq!(app.status, "等待另一台连接");
        set_state(&mut app, WorkerState::Reconnecting);
        app.poll();
        assert_eq!(app.status, "正在重连可信设备");
        set_state(&mut app, WorkerState::Failed);
        app.poll();
        assert!(app.last_failure);
        set_state(&mut app, WorkerState::Stopped);
        app.poll();
        assert!(
            app.last_failure,
            "a final stop must not hide the earlier failure"
        );
        assert_eq!(app.workspace_view().title, "连接未完成，正在结束");
        app.stop();
        set_state(&mut app, WorkerState::Authenticated);
        app.poll();
        assert!(!app.connected);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn old_configuration_never_enables_reconnect_implicitly() -> Result<()> {
        let config: Config = serde_json::from_str(r#"{"allow":true,"native":true}"#)?;
        assert!(!config.reconnect);
        Ok(())
    }
    #[test]
    fn delayed_worker_output_cannot_report_a_dead_process_as_connected() -> Result<()> {
        let fixture = super::tests::Fixture::new()?;
        let dir = fixture.path.clone();
        {
            let mut app = App::load(dir.clone());
            set_state(&mut app, WorkerState::Authenticated);
            app.poll();
            assert!(!app.connected);
            assert_eq!(app.status, "离线");
        }
        fixture.close()?;
        Ok(())
    }
}
