//! Chinese pairing flow; only real owned-child barriers reach enrollment.
use super::{
    config_store, enrollment_store, pairing_receipt,
    pairing_supervisor::{Mode, Phase, Supervisor},
    App, Config, Identity,
};
use anyhow::{Context, Result};
use eframe::egui;
use peerglide_transport as transport;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::desktop_style::{self, tokens, Tone};
use crate::icons::{self, Icon};
use crate::motion;
use peerglide_protocol::pairing_worker::{Failure, StopReason};

/// Digits in a pairing code; the worker accepts exactly eight ASCII digits.
const CODE_LEN: usize = 8;
/// Cells before the wider gap that splits the code into two groups.
const HALF: usize = 4;
const CODE_LABEL: &str = "八位数字配对码";
const CODE_CELLS_ID: &str = "pairing_code_cells";
const CELL_W: f32 = 34.0;
const CELL_H: f32 = 48.0;
const CELL_GAP: f32 = 2.0;
const GROUP_GAP: f32 = 18.0;
const CARD_H: f32 = 48.0;
const CARD_MIN_W: f32 = 140.0;
/// Pairing stages shown as dots. Each name stays visible beneath its dot.
const STAGES: [&str; 5] = ["准备", "连接", "核验", "记住", "回执"];
const DOTS_H: f32 = 36.0;
const DOT_TOP: f32 = 8.0;
const LABEL_TOP: f32 = 18.0;
const DOT_RADIUS: f32 = 4.5;

#[derive(Clone)]
struct Origin {
    generation: u64,
    config: Config,
    raw: Option<Vec<u8>>,
    peer: Option<Vec<u8>>,
    local: Vec<u8>,
    next: Config,
}
fn optional_peer(dir: &Path) -> Result<Option<Vec<u8>>> {
    let path = dir.join("trusted-peer.crt.der");
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
        Ok(_) => Ok(Some(transport::read_certificate(&path)?)),
    }
}
fn parse_address(text: &str) -> Result<SocketAddr> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "请填写另一台电脑的 IP 地址");
    let address = text
        .parse::<SocketAddr>()
        .or_else(|_| text.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 24871)))
        .map_err(|_| anyhow::anyhow!("地址格式不正确，带端口的 IPv6 地址请加方括号"))?;
    anyhow::ensure!(
        !address.ip().is_unspecified()
            && !address.ip().is_multicast()
            && address.ip() != IpAddr::V4(Ipv4Addr::BROADCAST)
            && address.port() != 0,
        "请使用有效的单播地址和端口"
    );
    if let SocketAddr::V6(address) = address {
        anyhow::ensure!(
            address.ip().to_ipv4_mapped().is_none(),
            "请直接填写 IPv4 地址"
        );
        anyhow::ensure!(
            !address.ip().is_unicast_link_local() || address.scope_id() != 0,
            "IPv6 链路本地地址需要连接端的数字接口编号"
        );
    }
    Ok(address)
}

fn local_offer_address(ip: IpAddr, listening: SocketAddr) -> Option<String> {
    let port = listening.port();
    match ip {
        IpAddr::V4(ip) if listening.is_ipv4() && (ip.is_private() || ip.is_link_local()) => {
            Some(format!("{ip}:{port}"))
        }
        IpAddr::V6(ip) if listening.is_ipv6() && ip.is_unique_local() => {
            Some(format!("[{ip}]:{port}"))
        }
        IpAddr::V6(ip) if listening.is_ipv6() && ip.is_unicast_link_local() => {
            Some(format!("[{ip}%连接端接口编号]:{port}"))
        }
        _ => None,
    }
}

impl Origin {
    fn capture(app: &App, mut next: Config) -> Result<Self> {
        let local = Identity::load(&app.identity_dir())?.certificate;
        let peer = optional_peer(&app.dir)?;
        anyhow::ensure!(
            peer.as_deref().map(transport::fingerprint) == app.config.fingerprint,
            "旧设备资料不一致，请先核验原文件"
        );
        let raw = config_store::read(&app.dir.join("settings.json"))?;
        // The code host defaults to right. Mirror only a fresh joiner's default
        // in the pending transaction. Even a saved right edge may be deliberate.
        if !next.listen && peer.is_none() && raw.is_none() && next.edge == "right" {
            next.edge = "left".into();
        }
        Ok(Self {
            generation: 0,
            config: app.config.clone(),
            raw,
            peer,
            local,
            next,
        })
    }
    fn check(&self, dir: &Path, expected: &Config) -> Result<()> {
        anyhow::ensure!(
            config_store::read(&dir.join("settings.json"))? == self.raw,
            "配对期间设置已变化，原文件保留"
        );
        anyhow::ensure!(optional_peer(dir)? == self.peer, "配对期间旧设备证书已变化");
        anyhow::ensure!(
            Identity::load(&dir.join("identity"))?.certificate == self.local,
            "配对期间本机身份已变化"
        );
        anyhow::ensure!(*expected == self.config, "配对期间设备设置已变化");
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) open: bool,
    join_entry: bool,
    offer_ipv6: bool,
    supervisor: Supervisor,
    origin: Option<Origin>,
    name: String,
    address: String,
    code: String,
    message: String,
    discovery: super::pairing_discovery::Panel,
    feedback: Feedback,
    code_reveal: motion::Retrigger<bool>,
}
impl Drop for Panel {
    fn drop(&mut self) {
        peerglide_protocol::pairing_worker::clear_code(&mut self.code);
    }
}
impl Panel {
    pub(super) fn open(&mut self, name: &str, address: &str) {
        if !self.needs_poll() {
            if let Err(error) = self.supervisor.reset_finished() {
                self.message = format!("无法开始新配对：{error:#}");
                return;
            }
            self.origin = None;
            self.feedback = Feedback::default();
        }
        self.open = true;
        self.code_reveal = motion::Retrigger::default();
        self.join_entry = false;
        self.offer_ipv6 = false;
        self.name = name.into();
        self.address = address
            .parse::<SocketAddr>()
            .map(|mut address| {
                address.set_port(24871);
                address.to_string()
            })
            .unwrap_or_default();
        self.message.clear();
    }
    fn select_entry(&mut self, join: bool) {
        if self.join_entry != join {
            self.discovery.stop();
            peerglide_protocol::pairing_worker::clear_code(&mut self.code);
            self.message.clear();
            self.feedback.code_error = false;
            self.join_entry = join;
        }
    }
    pub(super) fn needs_poll(&self) -> bool {
        self.supervisor.needs_poll() || self.discovery.needs_poll()
    }
    pub(super) fn blocks_actions(&self) -> bool {
        self.open || self.needs_poll()
    }
    fn discovery_offer(&self) -> Option<super::pairing_discovery::Offer> {
        let (address, attempts_remaining) = self.supervisor.offer_hint_state()?;
        Some(super::pairing_discovery::Offer {
            generation: self.supervisor.generation(),
            attempts_remaining,
            port: address.port(),
            ipv6: address.is_ipv6(),
        })
    }
    pub(super) fn cancel(&mut self) {
        self.supervisor.cancel();
        self.discovery.stop();
        self.origin = None;
        peerglide_protocol::pairing_worker::clear_code(&mut self.code);
    }
    fn close(&mut self) {
        self.open = false;
        self.cancel();
    }

    fn worker() -> Result<PathBuf> {
        Ok(std::env::current_exe()?.with_file_name(if cfg!(windows) {
            "peerglide.exe"
        } else {
            "peerglide"
        }))
    }
    fn start(
        &mut self,
        app: &App,
        ctx: &egui::Context,
        mode: Mode,
        connect: Option<SocketAddr>,
        worker: &Path,
    ) -> Result<()> {
        anyhow::ensure!(
            app.instance_lock.is_some() && app.config_store.is_some() && !app.enrollment_blocked,
            "设备资料只读，请先恢复原文件"
        );
        app.validate_pairing_receipt()?;
        anyhow::ensure!(
            !app.quit_check_mode
                && !app.resource_check_mode
                && !app.recording_mode
                && !app.close_requested,
            "当前窗口不能开始配对"
        );
        anyhow::ensure!(
            app.child.is_none() && !app.recovery_blocked && app.pending_start.is_none(),
            "请先停止会话并确认本机输入已恢复"
        );
        anyhow::ensure!(!self.supervisor.needs_poll(), "请等待上次配对进程结束");
        anyhow::ensure!(self.name.chars().count() <= 80, "电脑名称过长");
        let mut next = app.config.clone();
        next.peer_name = if self.name.trim().is_empty() {
            "另一台电脑".into()
        } else {
            self.name.clone()
        };
        next.allow = false;
        next.shared_keyboard = false;
        next.pointer_handoff = false;
        next.native = false;
        next.reconnect = false;
        next.listen = connect.is_none();
        next.address = connect
            .map(|mut address| {
                address.set_port(24870);
                address.to_string()
            })
            .unwrap_or_default();
        let mut origin = Origin::capture(app, next)?;
        self.discovery.stop();
        let repaint = ctx.clone();
        self.supervisor.start(
            worker,
            &app.identity_dir(),
            mode,
            Arc::new(move || repaint.request_repaint()),
        )?;
        origin.generation = self.supervisor.generation();
        self.origin = Some(origin);
        self.message.clear();
        Ok(())
    }
    fn approve(&mut self, app: &App) -> Result<()> {
        let origin = self.origin.as_ref().context("本次配对已失效")?;
        origin.check(&app.dir, &app.config)?;
        anyhow::ensure!(
            origin.generation == self.supervisor.generation(),
            "配对目标已变化"
        );
        self.supervisor.approve()
    }
    pub(super) fn tick(&mut self, app: &mut App, _ctx: &egui::Context) {
        if app.close_requested {
            self.cancel();
        }
        self.supervisor.poll();
        let offer = self.discovery_offer();
        self.discovery.poll(offer);
        if !self.open && self.discovery.needs_poll() {
            self.discovery.stop();
        }
        if let Some(origin) = &self.origin {
            if origin.config != app.config
                && self.supervisor.phase() != Phase::AwaitingPeerSaved
                && self.supervisor.phase() != Phase::ReceiptReady
                && self.supervisor.phase() != Phase::Finishing
                && self.supervisor.phase() != Phase::Completed
            {
                self.cancel();
                self.message = "设置已变化，旧配对已停止。".into();
            }
        }
        if let Some(claim) = self.supervisor.take_save_request() {
            let result = (|| -> Result<()> {
                let origin = self.origin.as_ref().context("配对已取消")?;
                anyhow::ensure!(
                    claim.generation() == origin.generation
                        && self.supervisor.generation() == origin.generation,
                    "旧配对结果已失效"
                );
                anyhow::ensure!(claim.local_certificate() == origin.local, "本机身份已变化");
                let mut next = origin.next.clone();
                let context = claim.context();
                next.fingerprint = Some(transport::fingerprint(claim.certificate()));
                next.pairing_receipt = Some(pairing_receipt::Record::pending(
                    context,
                    &transport::fingerprint(&origin.local),
                    next.fingerprint.as_deref().unwrap(),
                )?);
                let dir = app.dir.clone();
                let current = app.config.clone();
                let store = app.config_store.as_mut().context("设置只读")?;
                enrollment_store::commit_guarded(store, &next, claim.certificate(), || {
                    origin.check(&dir, &current)?;
                    anyhow::ensure!(
                        claim.local_certificate() == origin.local,
                        "保存前本机身份已变化"
                    );
                    claim.claim()
                })?;
                app.config = next;
                if let Some(origin) = self.origin.as_mut() {
                    origin.config = app.config.clone();
                }
                self.supervisor.local_saved(context)?;
                Ok(())
            })();
            if let Err(error) = result {
                app.enrollment_blocked =
                    enrollment_store::ensure_idle(&app.dir.join("settings.json")).is_err();
                // A write error can follow durable intent; keep files and require
                // recovery, never restore the former trust or fabricate Saved.
                if !app.pairing_pending() {
                    app.config_store = None;
                }
                self.cancel();
                self.message = format!("保存结果需要核验：{error:#}。不要把取消当作两端都未保存。");
            }
        }
        if let Some(claim) = self.supervisor.take_receipt_request() {
            let result = (|| -> Result<()> {
                let origin = self.origin.as_ref().context("配对已取消")?;
                anyhow::ensure!(
                    claim.generation() == origin.generation
                        && self.supervisor.generation() == origin.generation,
                    "旧收据已失效"
                );
                let mut next = app.config.clone();
                let receipt = next.pairing_receipt.as_mut().context("缺少本机保存记录")?;
                anyhow::ensure!(
                    receipt.is_pending() && receipt.context() == claim.context(),
                    "收据不属于本次待确认登记"
                );
                receipt.mark_confirmed()?;
                let pending = app.config.clone();
                let dir = app.dir.clone();
                let store = app.config_store.as_mut().context("设置只读，收据待核验")?;
                store.save_guarded(&next, || {
                    anyhow::ensure!(
                        Identity::load(&dir.join("identity"))?.certificate
                            == claim.local_certificate(),
                        "本机身份已变化"
                    );
                    let peer = transport::read_certificate(&dir.join("trusted-peer.crt.der"))?;
                    anyhow::ensure!(
                        peer == claim.certificate()
                            && pending.fingerprint.as_deref()
                                == Some(transport::fingerprint(&peer).as_str()),
                        "设备已撤销或替换，旧收据无效"
                    );
                    let disk: Config = config_store::decode(
                        &config_store::read(&dir.join("settings.json"))?
                            .context("缺少待确认登记")?,
                    )?;
                    anyhow::ensure!(disk == pending, "待确认登记已变化");
                    claim.claim()
                })?;
                app.config = next;
                if let Some(origin) = self.origin.as_mut() {
                    origin.config = app.config.clone();
                }
                // Notification loss cannot downgrade the genuine stored receipt.
                self.supervisor.receipt_stored(claim.context())?;
                Ok(())
            })();
            if let Err(error) = result {
                self.cancel();
                self.message = format!("本机记录保留，完成通知待核验：{error:#}");
            }
        }
    }
    pub(super) fn ui(&mut self, app: &mut App, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.open {
            return;
        }
        if app.dialog.is_none()
            && ctx.input(|input| {
                input.modifiers == egui::Modifiers::NONE && input.key_pressed(egui::Key::Escape)
            })
        {
            self.close();
            return;
        }
        let now = ctx.input(|input| input.time);
        let phase = self.supervisor.phase();
        let needs_identity = app.local_fingerprint().is_none();
        let entering_code = self.join_entry
            && !needs_identity
            && !self.supervisor.needs_poll()
            && phase != Phase::Completed;
        self.feedback.observe(phase, self.join_entry, now);
        self.code_reveal.observe_appearance(
            phase == Phase::Listening && self.supervisor.displayed_code().is_some(),
            now,
            tokens::RESIZE_SECS + tokens::HOVER_SECS,
        );
        let body_height = motion::dialog_height(
            &ctx,
            egui::Id::unique("pairing_window_height"),
            self.target_height(needs_identity),
        );
        let body_id = match phase {
            Phase::Listening => "pairing-code",
            Phase::Verified | Phase::WaitingPeer => "pairing-confirm",
            _ => "pairing-body",
        };
        let width = (ui.available_width() - 56.0).clamp(1.0, 460.0);
        let room = ui.available_height();
        let art_height = if entering_code || room < 560.0 {
            76.0
        } else {
            104.0
        };
        let footer_room = if phase == Phase::Verified {
            135.0
        } else {
            56.0
        };
        let chrome = art_height + footer_room + 100.0;
        let top_gap = ((room - body_height - chrome) * 0.5).max(4.0);
        let body_height = body_height.min(room - top_gap - chrome).max(1.0);
        pairing_backdrop(ui);
        ui.vertical_centered(|ui| {
            ui.add_space(top_gap);
            let title = match phase {
                Phase::Listening => "本次配对码",
                Phase::Verified => "确认设备",
                Phase::WaitingPeer => "等待另一台确认",
                Phase::Completed => "已配对",
                _ if entering_code => "输入八位码",
                _ => "配对设备",
            };
            let dark = ui.visuals().dark_mode;
            ui.allocate_ui_with_layout(
                egui::vec2(width + 42.0, (room - top_gap).max(1.0)),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    desktop_style::card(ui)
                        .corner_radius(egui::CornerRadius::same(22))
                        .inner_margin(20.0)
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 12],
                            blur: 28,
                            spread: 0,
                            color: egui::Color32::from_black_alpha(if dark { 55 } else { 26 }),
                        })
                        .show(ui, |ui| {
                            ui.set_width(width);
                            ui.vertical_centered(|ui| {
                                let symbol = match phase {
                                    Phase::Verified | Phase::Completed => Icon::Check,
                                    Phase::Failed(_) | Phase::Stopped(_) => Icon::Warning,
                                    _ => Icon::Link,
                                };
                                super::visual_assets::handoff_art_with_height(
                                    ui, symbol, art_height,
                                );
                                ui.label(desktop_style::semibold(title, 24.0));
                                ui.add_space(8.0);
                                egui::ScrollArea::vertical()
                                    .id_salt(body_id)
                                    .max_height(body_height)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        ui.vertical_centered(|ui| {
                                            ui.add_space(12.0);
                                            self.body(app, ui, needs_identity);
                                        });
                                    });
                                if phase == Phase::Verified {
                                    ui.label("两台分别确认。接收、键鼠和自动重连仍关闭。");
                                    if app.config.fingerprint.is_some() {
                                        ui.weak("若身份不同，这会替换原设备登记。");
                                    }
                                }
                                ui.add_space(8.0);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, 40.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| self.footer(app, ui, now, needs_identity, entering_code),
                                );
                            });
                        });
                },
            );
        });
    }

    fn body(&mut self, app: &mut App, ui: &mut egui::Ui, needs_identity: bool) {
        if !self.supervisor.needs_poll() && self.supervisor.phase() != Phase::Completed {
            if needs_identity {
                ui.label("先创建本机安全身份，协同仍关闭。");
            } else {
                ui.small("两台电脑需在同一局域网");
            }
            if let Some(join) = entry_cards(ui, self.join_entry) {
                self.select_entry(join);
            }
            ui.add_space(10.0);
            if !needs_identity {
                ui.label("设备名称");
                ui.text_edit_singleline(&mut self.name);
                if self.join_entry {
                    self.join_fields(app, ui);
                } else {
                    self.offer_controls(app, ui);
                }
                ui.add_space(8.0);
                if ui
                    .button("高级配对…")
                    .on_hover_text("独立核对公开连接信息")
                    .clicked()
                {
                    self.open = false;
                    app.open_advanced_setup();
                }
            }
        }
        if let Some((code, address)) = self
            .supervisor
            .displayed_code()
            .filter(|_| self.supervisor.phase() == Phase::Listening)
        {
            let opacity = code_opacity(self.code_reveal.tick(ui.ctx()));
            ui.scope(|ui| {
                ui.multiply_opacity(opacity);
                if is_cells_code(code) {
                    shown_code(ui, code);
                } else {
                    ui.heading(code);
                }
            });
            warning_line(ui, "在另一台输入短码。请勿公开分享。");
            for interface in if_addrs::get_if_addrs().unwrap_or_default() {
                if let Some(endpoint) = local_offer_address(interface.ip(), address) {
                    ui.label(format!("本机地址 {endpoint}"));
                }
            }
            if let Some(offer) = self.discovery_offer() {
                let own = self
                    .supervisor
                    .local_certificate_snapshot()
                    .map(transport::fingerprint);
                self.discovery.ui(ui, own, Some(offer), false);
            }
        }
        let phase = self.supervisor.phase();
        if phase != Phase::Idle {
            if !needs_identity {
                stage_dots(ui, self.feedback.stage, stage_of(phase).is_none());
            }
            let glyph = self.feedback.glyph(ui.ctx(), self.supervisor.needs_poll());
            status_row(ui, glyph, phase_text(phase));
        }
        approval_row(ui, phase, &self.name);
        if app.pairing_pending() {
            ui.colored_label(
                egui::Color32::from_rgb(185, 110, 25),
                "已保存，等待另一台回执，暂不能连接。断线或退出后请重新核验或撤销，旧授权不会恢复。",
            );
        }
        if app.pairing_pending()
            && !self.supervisor.needs_poll()
            && ui.button("撤销待确认登记").clicked()
        {
            self.cancel();
            self.message = match app.revoke() {
                Ok(()) => "待确认登记已撤销，本机身份保留。".into(),
                Err(error) => format!("撤销未确认：{error:#}"),
            };
        }
        if !self.message.is_empty() {
            ui.separator();
            ui.label(&self.message);
        }
    }

    fn prepare_identity(&mut self, app: &App, ui: &mut egui::Ui, width: f32) {
        let can_prepare = app.instance_lock.is_some()
            && app.config_store.is_some()
            && !app.enrollment_blocked
            && !app.quit_check_mode
            && !app.recording_mode;
        if ui
            .add_enabled(
                can_prepare,
                desktop_style::primary("准备这台电脑").min_size(egui::vec2(width, 38.0)),
            )
            .clicked()
        {
            self.message = match Identity::create(&app.identity_dir()) {
                Ok(_) => "本机身份已创建。".into(),
                Err(error) => format!("身份未创建，原文件保留：{error:#}"),
            };
        }
    }

    fn offer_controls(&mut self, app: &mut App, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.offer_ipv6, false, "IPv4");
            ui.selectable_value(&mut self.offer_ipv6, true, "IPv6");
        });
        if ui.add(desktop_style::primary("显示我的配对码")).clicked() {
            let bind = if self.offer_ipv6 {
                SocketAddr::from((Ipv6Addr::UNSPECIFIED, 24871))
            } else {
                SocketAddr::from((Ipv4Addr::UNSPECIFIED, 24871))
            };
            let result = Self::worker()
                .and_then(|worker| self.start(app, ui.ctx(), Mode::Offer(bind), None, &worker));
            if let Err(error) = result {
                self.message = format!("尚未开始：{error:#}");
            }
        }
    }

    fn join_fields(&mut self, app: &App, ui: &mut egui::Ui) {
        ui.add(egui::TextEdit::singleline(&mut self.address).hint_text("另一台的 IP 地址"));
        ui.label(CODE_LABEL);
        let offset = self.feedback.shake_offset(ui.ctx());
        let (_, edited) = code_cells(ui, &mut self.code, offset, self.feedback.code_error);
        if edited {
            self.feedback.code_error = false;
        }
        if let Some(address) = self.discovery.ui(ui, app.local_fingerprint(), None, true) {
            self.select_address(address);
        }
    }

    fn verify_join(&mut self, app: &App, ctx: &egui::Context, now: f64) {
        let input = (|| -> Result<(SocketAddr, Mode)> {
            let address = parse_address(&self.address)?;
            let mode = Mode::connect(address, std::mem::take(&mut self.code))?;
            Ok((address, mode))
        })();
        let result = match input {
            Err(error) => {
                self.feedback.reject(now);
                Err(error)
            }
            Ok((address, mode)) => {
                Self::worker().and_then(|worker| self.start(app, ctx, mode, Some(address), &worker))
            }
        };
        if let Err(error) = result {
            self.message = format!("尚未开始：{error:#}");
        }
    }

    fn footer(
        &mut self,
        app: &mut App,
        ui: &mut egui::Ui,
        now: f64,
        needs_identity: bool,
        entering_code: bool,
    ) {
        // Keep the escape action next to the primary action, outside the scroll area.
        let phase = self.supervisor.phase();
        let preparing =
            needs_identity && !self.supervisor.needs_poll() && phase != Phase::Completed;
        let verifying = entering_code && self.join_entry;
        let has_primary =
            preparing || verifying || matches!(phase, Phase::Verified | Phase::Completed);
        let width = if has_primary {
            ((ui.available_width() - ui.spacing().item_spacing.x) * 0.5).max(1.0)
        } else {
            ui.available_width()
        };
        let size = egui::vec2(width, 38.0);
        let dismiss = match phase {
            Phase::Verified => "拒绝",
            _ if self.supervisor.needs_poll() => "取消",
            _ => "关闭",
        };
        if ui
            .add(egui::Button::new(dismiss).min_size(size))
            .on_hover_text("Esc 关闭")
            .clicked()
        {
            self.close();
            return;
        }
        if preparing {
            self.prepare_identity(app, ui, width);
        }
        if verifying
            && ui
                .add(desktop_style::primary("核验设备").min_size(size))
                .clicked()
        {
            self.verify_join(app, ui.ctx(), now);
        }
        if phase == Phase::Verified
            && ui
                .add(desktop_style::primary("记住这台设备").min_size(size))
                .clicked()
        {
            if let Err(error) = self.approve(app) {
                self.cancel();
                self.message = format!("未确认：{error:#}");
            }
        }
        if phase == Phase::Completed
            && ui
                .add(desktop_style::primary("排列屏幕").min_size(size))
                .clicked()
        {
            app.page = super::Page::Devices;
            app.device_tab = super::DeviceTab::Device;
            self.open = false;
        }
    }

    fn select_address(&mut self, address: SocketAddr) {
        self.address = address.to_string();
        peerglide_protocol::pairing_worker::clear_code(&mut self.code);
        self.message = "地址已填，身份待核验。请输入另一台的短码。".into();
    }

    /// Leave room for the active step and keep the footer outside its scroll area.
    fn target_height(&self, needs_identity: bool) -> f32 {
        if needs_identity {
            return 144.0;
        }
        match self.supervisor.phase() {
            Phase::Listening => 280.0,
            Phase::Verified | Phase::WaitingPeer | Phase::Completed => 252.0,
            _ if self.supervisor.needs_poll() => 252.0,
            _ if self.join_entry => 360.0,
            _ => 240.0,
        }
    }
}

/// Decorative devices behind the raised pairing card. Use the existing built-in
/// art, independent of the enrollment state, without drawing live screen content.
fn pairing_backdrop(ui: &egui::Ui) {
    use super::visual_assets::{device_art, DeviceKind};
    let bounds = ui.available_rect_before_wrap();
    let mut painter = ui.painter_at(bounds);
    let dark = ui.visuals().dark_mode;
    desktop_style::canvas_wash(&painter, bounds, dark);
    painter.multiply_opacity(if dark { 0.28 } else { 0.30 });
    for (direction, kind) in [(-1.0, DeviceKind::Desktop), (1.0, DeviceKind::Laptop)] {
        if let Some(art) = device_art(ui.ctx(), kind) {
            let width = (bounds.width() * 0.36).min(bounds.height() * 0.56 * art.aspect);
            let center = bounds.center() + egui::vec2(direction * bounds.width() * 0.26, 0.0);
            let rect = egui::Rect::from_center_size(center, egui::vec2(width, width / art.aspect));
            painter.image(art.texture.id(), rect, art.uv, egui::Color32::WHITE);
        }
    }
}

/// Two independent states: a local click never marks the other computer as confirmed.
fn approval_row(ui: &mut egui::Ui, phase: Phase, name: &str) {
    let (local, peer) = match phase {
        Phase::Verified => (("待确认", Tone::Accent), ("需独立确认", Tone::Neutral)),
        Phase::WaitingPeer => (("已确认", Tone::Good), ("待确认", Tone::Neutral)),
        Phase::SaveReady => (("保存中", Tone::Accent), ("已确认", Tone::Good)),
        Phase::AwaitingPeerSaved => (("已保存", Tone::Good), ("待回执", Tone::Neutral)),
        Phase::ReceiptReady | Phase::Finishing | Phase::Completed => {
            (("已保存", Tone::Good), ("已保存", Tone::Good))
        }
        _ => return,
    };
    ui.add_space(8.0);
    desktop_style::card(ui).inner_margin(8.0).show(ui, |ui| {
        ui.columns(2, |columns| {
            let peer_name = if name.trim().is_empty() {
                "另一台".into()
            } else {
                format!("另一台 · {name}")
            };
            let sides = [(0, "本机", local), (1, peer_name.as_str(), peer)];
            for (column, label, (status, tone)) in sides {
                columns[column].vertical_centered(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(label).strong()).truncate());
                    desktop_style::pill(ui, status, tone);
                });
            }
        });
    });
}

/// Give the window time to expand before revealing the transient short code.
fn code_opacity(progress: f32) -> f32 {
    motion::fade_alpha((progress - 0.7) / 0.3)
}

/// Result shown by the M9 stroke beside the phase sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Success,
    Failure,
}

/// Glyph beside the phase sentence: nothing, the discrete spinner, or a check or cross with
/// its drawing progress.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Glyph {
    Blank,
    Spinner,
    Check(f32),
    Cross(f32),
}

/// State of one stage dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dot {
    Done,
    Current,
    Halted,
    Pending,
}

/// Presentation memory of the pairing window: the last observed phase, the last stage it
/// reached and the one-shot M8 and M9 animations. Nothing here feeds pairing decisions.
#[derive(Default)]
struct Feedback {
    phase: Option<Phase>,
    stage: usize,
    outcome: Option<(Outcome, motion::OneShot)>,
    shake: Option<motion::OneShot>,
    code_error: bool,
}

impl Feedback {
    /// Records the supervisor phase once per frame. A change into a final phase starts one
    /// check or cross drawing, and a rejected code on the entering side shakes once. The
    /// first observation only records, so reopening the window never replays old feedback.
    fn observe(&mut self, phase: Phase, join: bool, now: f64) {
        if let Some(stage) = stage_of(phase) {
            self.stage = stage;
        }
        let Some(previous) = self.phase.replace(phase) else {
            let finished = motion::OneShot::finished();
            self.outcome = outcome_of(phase).map(|outcome| (outcome, finished));
            return;
        };
        if previous == phase {
            return;
        }
        let shot = motion::OneShot::start(now, tokens::STROKE_DRAW_SECS);
        self.outcome = outcome_of(phase).map(|outcome| (outcome, shot));
        if join && phase == Phase::Failed(Failure::Authentication) {
            self.reject(now);
        }
    }

    /// A rejected code or address: shake the code cells once and mark them until edited.
    fn reject(&mut self, now: f64) {
        self.shake = Some(motion::OneShot::start(now, tokens::SHAKE_SECS));
        self.code_error = true;
    }

    /// Horizontal M8 offset. Asks for frames only while the shake runs.
    fn shake_offset(&self, ctx: &egui::Context) -> f32 {
        match &self.shake {
            Some(shake) => motion::shake_offset(shake.tick(ctx)),
            None => 0.0,
        }
    }

    /// The final check or cross wins over the spinner; the spinner shows while the pairing
    /// child is polled, which is when the existing 100 ms activity beat repaints.
    fn glyph(&self, ctx: &egui::Context, waiting: bool) -> Glyph {
        match &self.outcome {
            Some((Outcome::Success, shot)) => Glyph::Check(shot.tick(ctx)),
            Some((Outcome::Failure, shot)) => Glyph::Cross(shot.tick(ctx)),
            None if waiting => Glyph::Spinner,
            None => Glyph::Blank,
        }
    }
}

/// Stage index of a phase; `STAGES.len()` once complete. Stop and failure phases have none,
/// so the dots keep the last stage reached and mark it halted.
fn stage_of(phase: Phase) -> Option<usize> {
    match phase {
        Phase::Idle | Phase::Starting => Some(0),
        Phase::Listening => Some(1),
        Phase::Verifying => Some(2),
        Phase::Verified | Phase::WaitingPeer | Phase::SaveReady => Some(3),
        Phase::AwaitingPeerSaved | Phase::ReceiptReady | Phase::Finishing => Some(4),
        Phase::Completed => Some(STAGES.len()),
        Phase::Stopping | Phase::Stopped(_) | Phase::Failed(_) => None,
    }
}

/// Final result of a phase. A stop the user asked for is not a failure.
fn outcome_of(phase: Phase) -> Option<Outcome> {
    match phase {
        Phase::Completed => Some(Outcome::Success),
        Phase::Failed(_) => Some(Outcome::Failure),
        Phase::Stopped(reason) if reason != StopReason::Cancelled => Some(Outcome::Failure),
        _ => None,
    }
}

/// Sentence for each phase. Stop, failure, save and receipt states keep full sentences.
fn phase_text(phase: Phase) -> &'static str {
    match phase {
        Phase::Idle => "尚未开始",
        Phase::Starting => "正在准备核验",
        Phase::Listening => "等待另一台电脑",
        Phase::Verifying => "正在核验身份",
        Phase::Verified => "身份已核验，尚未记住设备",
        Phase::WaitingPeer => "等另一台确认",
        Phase::SaveReady => "正在保存本机登记",
        Phase::AwaitingPeerSaved => "本机已记住，等待另一台保存回执",
        Phase::ReceiptReady => "正在保存完成回执",
        Phase::Finishing => "本机回执已保存，正在结束核验",
        Phase::Completed => "已配对，两端均已保存",
        Phase::Stopping => "正在停止核验",
        Phase::Stopped(_) => "核验已停止；已写入的记录会保留",
        Phase::Failed(_) => "核验未完成，请检查两端状态",
    }
}

fn dot_state(index: usize, stage: usize, halted: bool) -> Dot {
    if index < stage {
        Dot::Done
    } else if index > stage {
        Dot::Pending
    } else if halted {
        Dot::Halted
    } else {
        Dot::Current
    }
}

/// ASCII digit for an ASCII or full-width digit; anything else is dropped.
fn code_digit(c: char) -> Option<char> {
    if c.is_ascii_digit() {
        return Some(c);
    }
    let offset = u32::from(c).checked_sub(u32::from('０'))?;
    if offset < 10 {
        return char::from_digit(offset, 10);
    }
    None
}

/// Reserves the whole code up front, so typing never reallocates and strands digits.
fn reserve_code(code: &mut String) {
    if code.capacity() < CODE_LEN {
        code.reserve_exact(CODE_LEN.saturating_sub(code.len()));
    }
}

/// Appends the digits of `text` until the code is full. Returns true when it changed.
fn push_digits(code: &mut String, text: &str) -> bool {
    let before = code.len();
    for digit in text.chars().filter_map(code_digit) {
        if code.len() >= CODE_LEN {
            break;
        }
        code.push(digit);
    }
    code.len() != before
}

/// A paste holding a whole code replaces the buffer with its first eight digits; a shorter
/// paste appends like typing.
fn paste_code(code: &mut String, text: &str) -> bool {
    let digits = text.chars().filter_map(code_digit).count();
    if digits < CODE_LEN {
        return push_digits(code, text);
    }
    peerglide_protocol::pairing_worker::clear_code(code);
    push_digits(code, text);
    true
}

/// Applies typed text, IME commits, pastes and backspace presses to the code buffer.
fn apply_code_events(code: &mut String, events: &[egui::Event]) -> bool {
    use egui::{Event, ImeEvent, Key};
    reserve_code(code);
    let mut changed = false;
    for event in events {
        match event {
            Event::Text(text) | Event::Ime(ImeEvent::Commit(text)) => {
                changed |= push_digits(code, text);
            }
            Event::Paste(text) => changed |= paste_code(code, text),
            Event::Key {
                key: Key::Backspace,
                pressed: true,
                ..
            } => changed |= code.pop().is_some(),
            _ => {}
        }
    }
    changed
}

fn is_cells_code(code: &str) -> bool {
    code.len() == CODE_LEN && code.bytes().all(|byte| byte.is_ascii_digit())
}

fn cells_width() -> f32 {
    let cells = CODE_LEN as f32;
    cells * CELL_W + (cells - 1.0) * CELL_GAP + GROUP_GAP
}

fn cell_rect(row: egui::Rect, index: usize) -> egui::Rect {
    let group = if index >= HALF { GROUP_GAP } else { 0.0 };
    let x = row.left() + index as f32 * (CELL_W + CELL_GAP) + group;
    egui::Rect::from_min_size(egui::pos2(x, row.top()), egui::vec2(CELL_W, CELL_H))
}

/// Eight code cells in two groups of four. A click focuses them; digits, IME commits,
/// pastes and backspace then edit `code` directly, with no blinking caret. `offset` moves
/// only the painted row for the M8 shake, never the click target. Returns whether `code`
/// changed this frame.
fn code_cells(
    ui: &mut egui::Ui,
    code: &mut String,
    offset: f32,
    error: bool,
) -> (egui::Response, bool) {
    let size = egui::vec2(cells_width(), CELL_H);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let id = egui::Id::unique(CODE_CELLS_ID);
    let response = ui.interact(rect, id, egui::Sense::click());
    if response.clicked() {
        response.request_focus();
    }
    let enabled = response.enabled();
    let focused = enabled && response.has_focus();
    let changed = focused && ui.input(|input| apply_code_events(code, &input.events));
    if focused {
        // The platform enables native IME only while a widget publishes this output,
        // the way TextEdit does; without it composed commits would never arrive.
        let slot = cell_rect(rect, code.len().min(CODE_LEN - 1));
        let thin = egui::vec2(1.0, slot.height());
        let cursor_rect = egui::Rect::from_min_size(slot.left_top(), thin);
        ui.output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect,
                cursor_rect,
                should_interrupt_composition: false,
            });
        });
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, enabled, CODE_LABEL));
    if ui.is_rect_visible(rect) {
        let row = rect.translate(egui::vec2(offset, 0.0));
        let caret = focused.then_some(code.len());
        paint_cells(ui, row, code.as_bytes(), caret, error);
    }
    (response, changed)
}

/// The code this computer offers, in the same cells, read only.
fn shown_code(ui: &mut egui::Ui, code: &str) {
    let size = egui::vec2(cells_width(), CELL_H);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let label = format!("本次配对码 {code}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
    if ui.is_rect_visible(rect) {
        paint_cells(ui, rect, code.as_bytes(), None, false);
    }
}

/// Cells and their digits; `caret_cell` outlines the next cell to fill while focused.
fn paint_cells(
    ui: &egui::Ui,
    row: egui::Rect,
    digits: &[u8],
    caret_cell: Option<usize>,
    has_error: bool,
) {
    let dark = ui.visuals().dark_mode;
    let accent = tokens::accent_color(dark);
    let danger = desktop_style::status_colors(dark, Tone::Danger).1;
    let line = tokens::line_color(dark);
    let edge = if has_error { danger } else { line };
    let ink = ui.visuals().text_color();
    let fill = ui.visuals().extreme_bg_color;
    let radius = f32::from(tokens::RADIUS_CONTROL);
    let font = egui::FontId::monospace(27.0);
    let painter = ui.painter();
    painter.rect_filled(row, radius, fill);
    painter.rect_stroke(
        row,
        radius,
        egui::Stroke::new(1.0, edge),
        egui::StrokeKind::Inside,
    );
    for index in 0..CODE_LEN {
        let cell = cell_rect(row, index);
        let active = caret_cell.map(|caret| caret.min(CODE_LEN - 1)) == Some(index);
        if active {
            painter.rect_stroke(
                cell,
                radius,
                egui::Stroke::new(2.0, accent),
                egui::StrokeKind::Inside,
            );
        } else if index >= digits.len() {
            let center = egui::pos2(cell.center().x, cell.bottom() - 12.0);
            painter.line_segment(
                [center - egui::vec2(5.0, 0.0), center + egui::vec2(5.0, 0.0)],
                egui::Stroke::new(1.0, line),
            );
        }
        let Some(&digit) = digits.get(index) else {
            continue;
        };
        let galley = painter.layout_no_wrap(char::from(digit).to_string(), font.clone(), ink);
        let at = cell.center() - galley.size() / 2.0;
        painter.galley(at, galley, ink);
    }
}

/// One of the two entry paths, painted as a large card.
struct EntryCard {
    icon: Icon,
    title: &'static str,
}

const SHOW_CARD: EntryCard = EntryCard {
    icon: Icon::Device,
    title: "我来显示配对码",
};

const ENTER_CARD: EntryCard = EntryCard {
    icon: Icon::Keyboard,
    title: "我来输入配对码",
};

/// The two entry paths side by side. Returns `Some(join)` when a card is clicked.
fn entry_cards(ui: &mut egui::Ui, join: bool) -> Option<bool> {
    let gap = tokens::SPACE_MD;
    let width = ((ui.available_width() - gap) / 2.0).max(CARD_MIN_W);
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (value, card) in [(false, SHOW_CARD), (true, ENTER_CARD)] {
            if entry_card(ui, &card, value == join, width).clicked() {
                chosen = Some(value);
            }
        }
    });
    chosen
}

/// Card with hover (M1), selection ring (M2) and a focus ring for keyboard users.
fn entry_card(ui: &mut egui::Ui, card: &EntryCard, on: bool, width: f32) -> egui::Response {
    let size = egui::vec2(width, CARD_H);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, card.title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let ctx = ui.ctx();
    let hover = motion::hover_mix(ctx, response.id.with("hover"), response.hovered());
    let select = motion::select_mix(ctx, response.id.with("select"), on);
    let dark = ui.visuals().dark_mode;
    let accent = tokens::accent_color(dark);
    let soft = desktop_style::selection_colors(ui).0;
    let radius = f32::from(tokens::RADIUS_CARD);
    let inside = egui::StrokeKind::Inside;
    let painter = ui.painter();
    painter.rect_filled(rect, radius, tokens::surface_color(dark));
    painter.rect_filled(rect, radius, tokens::faded(soft, hover.max(select)));
    let edge = egui::Stroke::new(1.0, tokens::line_color(dark));
    painter.rect_stroke(rect, radius, edge, inside);
    let ring = egui::Stroke::new(2.0, tokens::faded(accent, select));
    painter.rect_stroke(rect, radius, ring, inside);
    if response.has_focus() {
        let focus = egui::Stroke::new(1.5, accent);
        painter.rect_stroke(rect.expand(3.0), radius + 3.0, focus, inside);
    }
    let text = ui.visuals().text_color();
    let ink = if on { accent } else { text };
    let icon_center = egui::pos2(rect.left() + 30.0, rect.center().y);
    let icon_rect = egui::Rect::from_center_size(icon_center, egui::Vec2::splat(28.0));
    card.icon.paint(painter, icon_rect, ink);
    let title_font = egui::FontId::proportional(15.0);
    let title = painter.layout_no_wrap(card.title.to_owned(), title_font, ink);
    let x = rect.left() + 56.0;
    let title_top = rect.center().y - title.size().y / 2.0;
    painter.galley(egui::pos2(x, title_top), title, ink);
    response
}

fn dot_center(rect: egui::Rect, index: usize) -> egui::Pos2 {
    let step = rect.width() / STAGES.len() as f32;
    let x = rect.left() + step * (index as f32 + 0.5);
    egui::pos2(x, rect.top() + DOT_TOP)
}

/// Stage dots: done stages filled, the current one ringed and a halted one in the warning
/// tone. Every dot keeps its name beneath, so color is never the only cue.
fn stage_dots(ui: &mut egui::Ui, stage: usize, halted: bool) {
    let size = egui::vec2(ui.available_width(), DOTS_H);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let current = STAGES.get(stage).copied().unwrap_or("完成");
    let stage_label = format!("配对阶段：{current}");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, &stage_label)
    });
    if !ui.is_rect_visible(rect) {
        return;
    }
    let dark = ui.visuals().dark_mode;
    let accent = tokens::accent_color(dark);
    let line = tokens::line_color(dark);
    let muted = tokens::muted_color(dark);
    let text = ui.visuals().text_color();
    let warning = desktop_style::status_colors(dark, Tone::Warning).1;
    let fill = ui.visuals().window_fill;
    let painter = ui.painter();
    for index in 1..STAGES.len() {
        let color = if index <= stage { accent } else { line };
        let span = [dot_center(rect, index - 1), dot_center(rect, index)];
        painter.line_segment(span, egui::Stroke::new(1.5, color));
    }
    let font = egui::FontId::proportional(11.0);
    for (index, name) in STAGES.into_iter().enumerate() {
        let center = dot_center(rect, index);
        let state = dot_state(index, stage, halted);
        let color = match state {
            Dot::Done | Dot::Current => accent,
            Dot::Halted => warning,
            Dot::Pending => line,
        };
        painter.circle_filled(center, DOT_RADIUS, fill);
        if state == Dot::Pending {
            painter.circle_stroke(center, DOT_RADIUS, egui::Stroke::new(1.5, color));
        } else {
            painter.circle_filled(center, DOT_RADIUS, color);
        }
        if matches!(state, Dot::Current | Dot::Halted) {
            painter.circle_stroke(center, DOT_RADIUS + 3.0, egui::Stroke::new(1.5, color));
        }
        let ink = if state == Dot::Pending { muted } else { text };
        let galley = painter.layout_no_wrap(name.to_owned(), font.clone(), ink);
        let at = egui::pos2(center.x - galley.size().x / 2.0, rect.top() + LABEL_TOP);
        painter.galley(at, galley, ink);
    }
}

/// Spinner, check or cross beside the phase sentence, which always stays visible.
fn status_row(ui: &mut egui::Ui, glyph: Glyph, text: &str) {
    ui.horizontal(|ui| {
        let size = egui::Vec2::splat(tokens::ICON_MEDIUM);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        paint_glyph(ui, rect, glyph);
        ui.label(text);
    });
}

/// Paints a glyph. The spinner reads time only and never schedules a repaint (M11).
fn paint_glyph(ui: &egui::Ui, rect: egui::Rect, glyph: Glyph) {
    let dark = ui.visuals().dark_mode;
    let painter = ui.painter();
    match glyph {
        Glyph::Blank => {}
        Glyph::Spinner => {
            let now = ui.input(|input| input.time);
            let ink = tokens::accent_color(dark);
            icons::paint_spinner(painter, rect, ink, motion::spinner_head_for(ui.ctx(), now));
        }
        Glyph::Check(progress) => {
            let ink = desktop_style::status_colors(dark, Tone::Good).1;
            icons::paint_check_progress(painter, rect, ink, progress);
        }
        Glyph::Cross(progress) => {
            let ink = desktop_style::status_colors(dark, Tone::Danger).1;
            icons::paint_cross_progress(painter, rect, ink, progress);
        }
    }
}

/// A caution sentence led by the warning icon; the sentence carries the meaning.
fn warning_line(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        let size = egui::Vec2::splat(tokens::ICON_SMALL);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let dark = ui.visuals().dark_mode;
        let ink = desktop_style::status_colors(dark, Tone::Warning).1;
        Icon::Warning.paint(ui.painter(), rect, ink);
        ui.label(text);
    });
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    mod captures;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    fn key(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn text(text: &str) -> egui::Event {
        egui::Event::Text(text.into())
    }
    fn paste(text: &str) -> egui::Event {
        egui::Event::Paste(text.into())
    }
    // Every code below is a synthetic UI buffer, never authentication.
    #[test]
    fn code_events_keep_eight_digits_and_handle_backspace_and_paste_edges() {
        let mut code = String::new();
        assert!(apply_code_events(&mut code, &[text("1a2 3"), text("４")]));
        assert_eq!(code, "1234");
        assert!(!apply_code_events(&mut code, &[text("-x"), paste("abc")]));
        assert!(!apply_code_events(
            &mut code,
            &[key(egui::Key::Backspace, false)]
        ));
        assert_eq!(code, "1234");
        assert!(apply_code_events(
            &mut code,
            &[key(egui::Key::Backspace, true)]
        ));
        assert_eq!(code, "123");
        let commit = egui::Event::Ime(egui::ImeEvent::Commit("4".into()));
        assert!(apply_code_events(&mut code, &[commit, paste("5")]));
        assert_eq!(code, "12345");
        // A short paste appends and stops at eight digits.
        assert!(apply_code_events(&mut code, &[paste("6789")]));
        assert_eq!(code, "12345678");
        assert!(!apply_code_events(&mut code, &[text("9")]));
        assert_eq!(code, "12345678");
        // A whole code replaces the buffer; extra digits after the eighth are dropped.
        assert!(apply_code_events(&mut code, &[paste(" 8765-4321 ")]));
        assert_eq!(code, "87654321");
        assert!(apply_code_events(&mut code, &[paste("123456789")]));
        assert_eq!(code, "12345678");
        let clear = vec![key(egui::Key::Backspace, true); CODE_LEN + 2];
        assert!(apply_code_events(&mut code, &clear));
        assert!(code.is_empty());
        assert!(!apply_code_events(
            &mut code,
            &[key(egui::Key::Backspace, true)]
        ));
        assert!(code.capacity() >= CODE_LEN);
        assert!(is_cells_code("01234567") && !is_cells_code("0123456"));
        assert!(!is_cells_code("0123456a") && !is_cells_code("０１２３４５６７"));
    }
    fn cells_pass(
        ctx: &egui::Context,
        code: &mut String,
        cell_events: Vec<egui::Event>,
    ) -> egui::Rect {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480.0, 200.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events: cell_events,
            ..Default::default()
        };
        let mut rect = egui::Rect::NOTHING;
        let output = ctx.run_ui(input, |ui| rect = code_cells(ui, code, 0.0, false).0.rect);
        output.drop_without_applying_deltas();
        rect
    }
    fn cells_ime_enabled(ctx: &egui::Context, code: &mut String) -> bool {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480.0, 200.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            code_cells(ui, code, 0.0, false);
        });
        let enabled = output.platform_output.ime.is_some();
        output.drop_without_applying_deltas();
        enabled
    }
    #[test]
    fn disabled_code_cells_ignore_text_and_do_not_request_ime() {
        let ctx = crate::tests::ui_context();
        let mut code = String::new();
        cells_pass(&ctx, &mut code, vec![]);
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique(CODE_CELLS_ID)));
        let input = egui::RawInput {
            events: vec![text("12345678")],
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            ui.add_enabled_ui(false, |ui| {
                let (response, changed) = code_cells(ui, &mut code, 0.0, false);
                assert!(!response.enabled() && !changed);
            });
        });
        assert!(code.is_empty() && output.platform_output.ime.is_none());
        output.drop_without_applying_deltas();
    }

    #[test]
    fn code_cells_take_input_only_after_focus() {
        let ctx = crate::tests::ui_context();
        let mut code = String::new();
        let rect = cells_pass(&ctx, &mut code, vec![text("12")]);
        assert!(code.is_empty(), "unfocused cells must ignore typing");
        assert!(
            !cells_ime_enabled(&ctx, &mut code),
            "no IME while unfocused"
        );
        assert!((rect.width() - cells_width()).abs() < 0.5);
        let at = rect.center();
        for pressed in [true, false] {
            let click = vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            cells_pass(&ctx, &mut code, click);
        }
        assert!(
            cells_ime_enabled(&ctx, &mut code),
            "focused cells enable IME"
        );
        cells_pass(&ctx, &mut code, vec![text("12")]);
        assert_eq!(code, "12");
        cells_pass(&ctx, &mut code, vec![key(egui::Key::Backspace, true)]);
        assert_eq!(code, "1");
        cells_pass(&ctx, &mut code, vec![paste("1234 5678")]);
        assert_eq!(code, "12345678");
        cells_pass(&ctx, &mut code, vec![text("9")]);
        assert_eq!(code, "12345678");
    }
    #[test]
    fn short_code_reveal_waits_for_the_window_and_honors_reduced_motion() {
        let mut reveal = motion::Retrigger::default();
        let duration = tokens::RESIZE_SECS + tokens::HOVER_SECS;
        reveal.observe_appearance(false, 0.0, duration);
        reveal.observe_appearance(true, 1.0, duration);
        assert_eq!(code_opacity(reveal.progress(1.1)), 0.0);
        let revealing = code_opacity(reveal.progress(1.24));
        assert!(revealing > 0.0 && revealing < 1.0);
        assert_eq!(code_opacity(reveal.progress(1.4)), 1.0);

        let ctx = egui::Context::default();
        motion::set_reduced(&ctx, true);
        ctx.run_ui(
            egui::RawInput {
                time: Some(1.1),
                ..Default::default()
            },
            |ui| assert_eq!(code_opacity(reveal.tick(ui.ctx())), 1.0),
        )
        .drop_without_applying_deltas();
    }

    #[test]
    fn rejected_code_shakes_once_and_then_stops_repainting() {
        let rejected = Phase::Failed(Failure::Authentication);
        let mut feedback = Feedback::default();
        feedback.observe(Phase::Idle, true, 0.0);
        feedback.observe(Phase::Verifying, true, 0.1);
        assert!(feedback.shake.is_none() && !feedback.code_error);
        feedback.observe(rejected, true, 0.2);
        let first = feedback.shake;
        assert!(first.is_some() && feedback.code_error);
        assert!(matches!(feedback.outcome, Some((Outcome::Failure, _))));
        for step in 1..30 {
            feedback.observe(rejected, true, 0.2 + f64::from(step) * 0.05);
        }
        assert_eq!(
            feedback.shake, first,
            "a lasting failure must not shake again"
        );
        let ctx = egui::Context::default();
        let requests = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&requests);
        ctx.set_request_repaint_callback(move |_| {
            observed.fetch_add(1, Ordering::SeqCst);
        });
        let mut offsets = Vec::new();
        let mut time = 0.2;
        let mut settled = None;
        while time < 1.4 {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| offsets.push(feedback.shake_offset(ui.ctx())));
            output.drop_without_applying_deltas();
            if settled.is_none() && time > 0.8 {
                settled = Some(requests.load(Ordering::SeqCst));
            }
            time += 1.0 / 60.0;
        }
        // Sensitivity: the shake moved and asked for frames while it ran.
        assert!(offsets.iter().any(|offset| offset.abs() > 1.0));
        assert!(settled.is_some_and(|count| count > 0));
        assert_eq!(offsets.last().copied(), Some(0.0));
        assert_eq!(Some(requests.load(Ordering::SeqCst)), settled);
        // The offering side sees the same failure as a cross, never a shake.
        let mut offering = Feedback::default();
        offering.observe(Phase::Listening, false, 0.0);
        offering.observe(rejected, false, 0.1);
        assert!(offering.shake.is_none() && !offering.code_error);
        assert!(matches!(offering.outcome, Some((Outcome::Failure, _))));
    }
    #[test]
    fn stage_dots_and_result_marks_follow_the_supervisor_phase() {
        let expected = [
            (Phase::Idle, Some(0)),
            (Phase::Starting, Some(0)),
            (Phase::Listening, Some(1)),
            (Phase::Verifying, Some(2)),
            (Phase::Verified, Some(3)),
            (Phase::WaitingPeer, Some(3)),
            (Phase::SaveReady, Some(3)),
            (Phase::AwaitingPeerSaved, Some(4)),
            (Phase::ReceiptReady, Some(4)),
            (Phase::Finishing, Some(4)),
            (Phase::Completed, Some(STAGES.len())),
            (Phase::Stopping, None),
            (Phase::Stopped(StopReason::Expired), None),
            (Phase::Failed(Failure::Protocol), None),
        ];
        for (phase, stage) in expected {
            assert_eq!(stage_of(phase), stage, "{}", phase_text(phase));
            assert!(!phase_text(phase).is_empty());
        }
        assert_eq!(dot_state(0, 2, false), Dot::Done);
        assert_eq!(dot_state(2, 2, false), Dot::Current);
        assert_eq!(dot_state(2, 2, true), Dot::Halted);
        assert_eq!(dot_state(3, 2, true), Dot::Pending);
        for index in 0..STAGES.len() {
            assert_eq!(dot_state(index, STAGES.len(), false), Dot::Done);
        }
        // A failure keeps the stage it reached and marks it halted.
        let mut feedback = Feedback::default();
        feedback.observe(Phase::Starting, true, 0.0);
        feedback.observe(Phase::Verifying, true, 0.1);
        feedback.observe(Phase::Stopped(StopReason::Expired), true, 0.2);
        assert_eq!(feedback.stage, 2);
        assert!(matches!(feedback.outcome, Some((Outcome::Failure, _))));
        assert!(feedback.shake.is_none(), "only a rejected code shakes");
        feedback.observe(Phase::Idle, true, 0.3);
        assert!(feedback.outcome.is_none() && feedback.stage == 0);
        // A stop the user asked for is not drawn as a failure.
        feedback.observe(Phase::Stopped(StopReason::Cancelled), true, 0.4);
        assert!(feedback.outcome.is_none());
        // Success draws once; reopening on a finished phase shows it already drawn.
        feedback.observe(Phase::Finishing, true, 0.5);
        feedback.observe(Phase::Completed, true, 0.6);
        let Some((Outcome::Success, shot)) = feedback.outcome else {
            panic!("completion must draw a check");
        };
        assert!(shot.progress(0.6) < 1.0);
        assert_eq!(shot.progress(1.0), 1.0);
        assert_eq!(feedback.stage, STAGES.len());
        let mut reopened = Feedback::default();
        reopened.observe(Phase::Completed, false, 9.0);
        let Some((Outcome::Success, shot)) = reopened.outcome else {
            panic!("a finished phase keeps its check");
        };
        assert_eq!(shot.progress(9.0), 1.0);
    }
    fn text_center(shape: &egui::epaint::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::epaint::Shape::Text(text) if text.galley.job.text == label => {
                Some(text.visual_bounding_rect().center())
            }
            egui::epaint::Shape::Vec(shapes) => shapes.iter().find_map(|s| text_center(s, label)),
            _ => None,
        }
    }
    fn window_pass(
        app: &mut App,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |root| app.desktop(root))
    }
    #[test]
    fn entry_cards_switch_paths_without_starting_pairing_or_creating_identity() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let before = app.config.clone();
        app.open_setup();
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        for (label, join) in [("我来输入配对码", true), ("我来显示配对码", false)] {
            let mut at = None;
            for _ in 0..2 {
                let output = window_pass(&mut app, &ctx, vec![]);
                let shapes = &output.shapes;
                at = shapes.iter().find_map(|s| text_center(&s.shape, label));
                output.drop_without_applying_deltas();
            }
            let at = at.with_context(|| format!("{label} absent"))?;
            for pressed in [true, false] {
                let click = vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                window_pass(&mut app, &ctx, click).drop_without_applying_deltas();
            }
            assert_eq!(app.pairing_panel.join_entry, join, "{label}");
            assert!(app.pairing_panel.open && !app.pairing_panel.needs_poll());
            assert!(app.config == before && app.child.is_none() && !app.native_confirmation);
            assert!(!app.identity_dir().exists() && !app.dir.join("settings.json").exists());
        }
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn escape_closes_pairing_and_clears_the_unsent_code() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let before = app.config.clone();
        app.open_setup();
        app.pairing_panel.code = "12345678".into();
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        window_pass(&mut app, &ctx, vec![key(egui::Key::Escape, true)])
            .drop_without_applying_deltas();
        assert!(!app.pairing_panel.open && !app.pairing_open);
        assert!(app.pairing_panel.code.is_empty() && !app.pairing_panel.needs_poll());
        assert!(app.config == before && app.child.is_none() && !app.native_confirmation);
        assert!(!app.identity_dir().exists() && !app.dir.join("settings.json").exists());
        drop(app);
        fixture.close()?;
        Ok(())
    }

    #[test]
    fn first_pairing_window_keeps_prepare_and_close_visible_in_both_entry_modes() -> Result<()> {
        fn text_rect(shape: &egui::epaint::Shape, label: &str) -> Option<egui::Rect> {
            match shape {
                egui::epaint::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.visual_bounding_rect())
                }
                egui::epaint::Shape::Vec(shapes) => shapes.iter().find_map(|s| text_rect(s, label)),
                _ => None,
            }
        }
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let before = app.config.clone();
        app.open_setup();
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        for size in [egui::vec2(1280.0, 800.0), egui::vec2(920.0, 700.0)] {
            for join in [false, true] {
                app.pairing_panel.select_entry(join);
                for pass in 0..2 {
                    let output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |root| app.desktop(root),
                    );
                    let labels = ["准备这台电脑", "关闭", "先创建本机安全身份，协同仍关闭。"];
                    let controls: Vec<_> = labels
                        .into_iter()
                        .map(|label| {
                            let bounds = output.shapes.iter().find_map(|s| {
                                text_rect(&s.shape, label).map(|rect| (s.clip_rect, rect))
                            });
                            (label, bounds)
                        })
                        .collect();
                    let idle_placeholder = output
                        .shapes
                        .iter()
                        .any(|s| text_rect(&s.shape, phase_text(Phase::Idle)).is_some());
                    output.drop_without_applying_deltas();
                    if pass == 1 {
                        assert!(!idle_placeholder);
                        for (label, bounds) in controls {
                            let (clip, rect) = bounds.with_context(|| format!("{label} absent"))?;
                            assert!(
                                clip.contains_rect(rect.expand2(egui::vec2(0.0, 10.0))),
                                "{label} clipped at {size:?}"
                            );
                        }
                    }
                }
                assert!(app.config == before && app.child.is_none());
                assert!(!app.pairing_panel.needs_poll() && !app.native_confirmation);
                assert!(!app.identity_dir().exists() && !app.dir.join("settings.json").exists());
            }
        }
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn changing_entry_clears_old_short_code_without_starting_pairing_or_network() {
        let mut panel = Panel::default();
        panel.code = "12345678".into(); // Only discarded input, never a credential accepted by a worker.
        panel.select_entry(true);
        assert!(panel.join_entry && panel.code.is_empty() && panel.origin.is_none());
        assert!(matches!(panel.supervisor.phase(), Phase::Idle) && !panel.needs_poll());
    }
    use std::time::{Duration, Instant};
    #[test]
    fn selecting_a_pairing_hint_only_fills_address_and_invalidates_old_code() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let app = App::load(fixture.path.join("profile"));
        let before = app.config.clone();
        let mut panel = Panel::default();
        panel.open("测试设备", "");
        let generation = panel.supervisor.generation();
        panel.code = "12345678".into(); // Synthetic UI buffer, never authentication.
        panel.select_address("192.168.1.2:24871".parse()?);
        assert_eq!(panel.address, "192.168.1.2:24871");
        assert!(panel.code.is_empty() && panel.origin.is_none() && !panel.needs_poll());
        assert_eq!(panel.supervisor.generation(), generation);
        assert!(app.config == before && app.child.is_none() && app.confirmed_fingerprint.is_none());
        assert!(!app.identity_dir().exists() && !app.dir.join("settings.json").exists());
        Ok(())
    }
    #[test]
    fn address_errors_are_chinese_and_never_echo_untrusted_text() -> Result<()> {
        assert_eq!(
            parse_address("127.0.0.1")?,
            "127.0.0.1:24871".parse::<SocketAddr>()?
        );
        assert_eq!(parse_address("::1")?, "[::1]:24871".parse()?);
        assert_eq!(
            parse_address("[fe80::1%2]:24871")?,
            "[fe80::1%2]:24871".parse()?
        );
        assert_eq!(
            local_offer_address("fe80::1".parse()?, "[::]:24871".parse()?),
            Some("[fe80::1%连接端接口编号]:24871".into())
        );
        assert!(local_offer_address("fd00::1".parse()?, "0.0.0.0:24871".parse()?).is_none());
        for text in [
            "",
            "private-invalid-marker",
            "0.0.0.0:0",
            "255.255.255.255:24871",
            "[fe80::1]:24871",
            "[::ffff:192.0.2.1]:24871",
            "[ff02::1%2]:24871",
        ] {
            let error = parse_address(text).unwrap_err().to_string();
            assert!(error
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)));
            assert!(!error.contains("private-invalid-marker") && !error.contains("syntax"));
        }
        Ok(())
    }
    #[test]
    fn pending_disk_metadata_never_recreates_a_session_or_bypasses_future_record_protection(
    ) -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let dir = fixture.path.join("profile");
        std::fs::create_dir(&dir)?;
        let local = Identity::create(&dir.join("identity"))?;
        let peer = Identity::generate()?;
        std::fs::write(dir.join("trusted-peer.crt.der"), &peer.certificate)?;
        let config = Config {
            fingerprint: Some(peer.fingerprint()),
            pairing_receipt: Some(pairing_receipt::Record::pending(
                [17; 32],
                &local.fingerprint(),
                &peer.fingerprint(),
            )?),
            ..Config::default()
        };
        // Synthetic context exercises local metadata validation, never auth.
        let bytes = config_store::encode(&config)?;
        std::fs::write(dir.join("settings.json"), &bytes)?;
        let mut app = App::load(dir.clone());
        assert!(
            app.pairing_pending() && app.config_store.is_some() && !app.pairing_panel.needs_poll()
        );
        assert!(app.start(false).is_err() && app.start(true).is_err());
        app.native_confirmation = true;
        assert!(app.request_native().is_err());
        assert!(!app.config.native && app.child.is_none());
        let mut future: serde_json::Value = serde_json::from_slice(&bytes)?;
        future["data"]["pairing_receipt"]["receipt_version"] = serde_json::json!(99);
        let future = serde_json::to_vec(&future)?;
        std::fs::write(dir.join("settings.json"), &future)?;
        // Even an already-open window cannot reset over a later foreign write.
        assert!(app.reset_settings().is_err());
        assert!(std::fs::read(dir.join("settings.json"))? == future);
        drop(app);
        let mut app = App::load(dir.clone());
        assert!(app.config_store.is_none());
        assert!(app.reset_settings().is_err() && app.start(false).is_err());
        assert!(std::fs::read(dir.join("settings.json"))? == future);
        Ok(())
    }
    fn worker() -> Result<PathBuf> {
        let path = std::env::var_os("PEERGLIDE_PAIRING_TEST_WORKER")
            .context("此专项必须提供真实CLI路径")?;
        let path = PathBuf::from(path);
        anyhow::ensure!(path.is_file(), "专项CLI不存在");
        Ok(path)
    }
    fn pump(
        a: &mut App,
        b: &mut App,
        pa: &mut Panel,
        pb: &mut Panel,
        ctx: &egui::Context,
        ready: impl Fn(&App, &App, &Panel, &Panel) -> bool,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            pa.tick(a, ctx);
            pb.tick(b, ctx);
            if ready(a, b, pa, pb) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        anyhow::bail!("GUI配对模型专项超时")
    }
    #[test]
    fn first_join_only_mirrors_an_unsaved_default_layout() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        Identity::create(&app.identity_dir())?;
        let mut next = app.config.clone();
        next.listen = false;
        assert_eq!(Origin::capture(&app, next.clone())?.next.edge, "left");
        assert_eq!(app.config.edge, "right");
        assert!(!app.dir.join("settings.json").exists());
        app.save_config()?;
        assert_eq!(Origin::capture(&app, next)?.next.edge, "right");
        Ok(())
    }

    fn claim_order_case(binary: &Path, case: u8) -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut a = App::load(fixture.path.join("a"));
        let mut b = App::load(fixture.path.join("b"));
        Identity::create(&a.identity_dir())?;
        Identity::create(&b.identity_dir())?;
        let ctx = crate::tests::ui_context();
        let mut pa = Panel::default();
        let mut pb = Panel::default();
        pa.start(&a, &ctx, Mode::Offer("127.0.0.1:0".parse()?), None, binary)?;
        pump(&mut a, &mut b, &mut pa, &mut pb, &ctx, |_, _, pa, _| {
            pa.supervisor.displayed_code().is_some()
        })?;
        let (code, address) = pa.supervisor.displayed_code().unwrap();
        let code = code.to_owned();
        pb.start(
            &b,
            &ctx,
            Mode::connect(address, code)?,
            Some(address),
            binary,
        )?;
        pump(&mut a, &mut b, &mut pa, &mut pb, &ctx, |_, _, pa, pb| {
            pa.supervisor.observation().is_some() && pb.supervisor.observation().is_some()
        })?;
        pa.approve(&a)?;
        pb.approve(&b)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            // Pause before the real GUI transaction callback to inject ordering.
            pa.supervisor.poll();
            pb.supervisor.poll();
            if pa.supervisor.phase() == Phase::SaveReady
                && pb.supervisor.phase() == Phase::SaveReady
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let claim = pa
            .supervisor
            .take_save_request()
            .context("missing actual save barrier")?;
        let origin = pa.origin.as_ref().unwrap().clone();
        let mut next = origin.next.clone();
        next.fingerprint = Some(transport::fingerprint(claim.certificate()));
        next.pairing_receipt = Some(pairing_receipt::Record::pending(
            claim.context(),
            &transport::fingerprint(claim.local_certificate()),
            next.fingerprint.as_deref().unwrap(),
        )?);
        let dir = a.dir.clone();
        let current = a.config.clone();
        if case == 0 {
            // An invalid key file must be noticed in the final locked guard.
            let key = a.identity_dir().join("node.key.der");
            let original = std::fs::read(&key)?;
            std::fs::write(&key, b"synthetic invalid key")?;
            let result = enrollment_store::commit_guarded(
                a.config_store.as_mut().unwrap(),
                &next,
                claim.certificate(),
                || {
                    origin.check(&dir, &current)?;
                    claim.claim()
                },
            );
            std::fs::write(&key, &original)?;
            assert!(
                result.is_err()
                    && !dir.join("settings.json").exists()
                    && !dir.join("enrollment-pending.json").exists()
            );
            pa.supervisor.cancel();
        } else if case == 1 {
            // Let actual peer/process EOF invalidate a held claim before use.
            pb.supervisor.stop_and_reap();
            let until = Instant::now() + Duration::from_secs(5);
            while pa.supervisor.needs_poll() && Instant::now() < until {
                pa.supervisor.poll();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let result = enrollment_store::commit_guarded(
            a.config_store.as_mut().unwrap(),
            &next,
            claim.certificate(),
            || {
                origin.check(&dir, &current)?;
                claim.claim()?;
                if case == 2 {
                    pa.supervisor.cancel();
                }
                Ok(())
            },
        );
        if case == 2 {
            result?;
            a.config = next;
            assert!(a.pairing_pending() && pa.supervisor.local_saved(claim.context()).is_err());
            let disk: Config =
                config_store::decode(&config_store::read(&dir.join("settings.json"))?.unwrap())?;
            assert!(disk
                .pairing_receipt
                .as_ref()
                .is_some_and(|r| r.is_pending()));
            assert!(!disk.native && !disk.allow && !disk.reconnect);
        } else {
            assert!(
                result.is_err()
                    && !dir.join("settings.json").exists()
                    && !dir.join("trusted-peer.crt.der").exists()
                    && !dir.join("enrollment-pending.json").exists()
            );
        }
        pa.supervisor.stop_and_reap();
        pb.supervisor.stop_and_reap();
        Ok(())
    }
    // Workspace unit tests compile this, then CI MUST run it after the matching
    // release CLI exists. It is not counted as passed while ignored.
    #[test]
    #[ignore = "requires exact-built CLI; mandatory post-release CI step"]
    fn real_gui_model_pairing_commits_pending_then_confirmed_without_native() -> Result<()> {
        let binary = worker()?;
        for case in 0..3 {
            claim_order_case(&binary, case)?;
        }
        let fixture = crate::tests::Fixture::new()?;
        let mut a = App::load(fixture.path.join("a"));
        let mut b = App::load(fixture.path.join("b"));
        let aid = Identity::create(&a.identity_dir())?;
        let bid = Identity::create(&b.identity_dir())?;
        let akey = std::fs::read(a.identity_dir().join("node.key.der"))?;
        let bkey = std::fs::read(b.identity_dir().join("node.key.der"))?;
        let ctx = crate::tests::ui_context();
        let mut pa = Panel::default();
        let mut pb = Panel::default();
        pa.name = "测试电脑B".into();
        pb.name = "测试电脑A".into();
        a.pairing_open = true;
        b.pairing_open = true;
        pa.start(&a, &ctx, Mode::Offer("127.0.0.1:0".parse()?), None, &binary)?;
        pump(&mut a, &mut b, &mut pa, &mut pb, &ctx, |_, _, pa, _| {
            pa.supervisor.displayed_code().is_some()
        })?;
        let (code, address) = pa.supervisor.displayed_code().unwrap();
        let code = code.to_owned();
        pb.start(
            &b,
            &ctx,
            Mode::connect(address, code)?,
            Some(address),
            &binary,
        )?;
        pump(&mut a, &mut b, &mut pa, &mut pb, &ctx, |_, _, pa, pb| {
            pa.supervisor.observation().is_some() && pb.supervisor.observation().is_some()
        })?;
        assert!(
            !a.dir.join("trusted-peer.crt.der").exists()
                && !b.dir.join("trusted-peer.crt.der").exists()
        );
        pa.approve(&a)?;
        pb.approve(&b)?;
        pump(&mut a, &mut b, &mut pa, &mut pb, &ctx, |a, b, _, _| {
            a.pairing_pending() || b.pairing_pending()
        })?;
        let pending = if a.pairing_pending() { &mut a } else { &mut b };
        let was_open = pending.pairing_open;
        pending.pairing_open = false;
        assert!(pending.start(false).is_err() && pending.start(true).is_err());
        assert!(pending
            .start_mode(super::super::SessionMode::Native)
            .is_err());
        pending.native_confirmation = true;
        assert!(pending.request_native().is_err());
        assert!(
            !pending.config.native
                && !pending.config.allow
                && !pending.config.reconnect
                && pending.child.is_none()
        );
        pending.pairing_open = was_open;
        pump(&mut a, &mut b, &mut pa, &mut pb, &ctx, |a, b, pa, pb| {
            a.config
                .pairing_receipt
                .as_ref()
                .is_some_and(|r| !r.is_pending())
                && b.config
                    .pairing_receipt
                    .as_ref()
                    .is_some_and(|r| !r.is_pending())
                && !pa.needs_poll()
                && !pb.needs_poll()
        })?;
        assert!(a.confirmed_fingerprint.is_none() && b.confirmed_fingerprint.is_none());
        assert!(a.config.fingerprint.as_deref() == Some(bid.fingerprint().as_str()));
        assert!(b.config.fingerprint.as_deref() == Some(aid.fingerprint().as_str()));
        // A fresh pair must listen on opposite sides before either user edits the layout.
        assert_eq!(a.displayed_edge(), "right");
        assert_eq!(
            b.displayed_edge(),
            "left",
            "return edge on the code entrant"
        );
        for app in [&a, &b] {
            assert!(
                !app.config.native
                    && !app.config.allow
                    && !app.config.reconnect
                    && app.child.is_none()
            );
            app.validate_pairing_receipt()?;
        }
        assert!(std::fs::read(a.identity_dir().join("node.key.der"))? == akey);
        assert!(std::fs::read(b.identity_dir().join("node.key.der"))? == bkey);
        pa.open("再次核验", &a.config.address);
        assert!(pa.supervisor.phase() == Phase::Idle);
        pa.start(&a, &ctx, Mode::Offer("127.0.0.1:0".parse()?), None, &binary)?;
        pa.cancel();
        pa.supervisor.stop_and_reap();
        assert!(a
            .config
            .pairing_receipt
            .as_ref()
            .is_some_and(|r| !r.is_pending()));
        let aa = a.dir.clone();
        let bb = b.dir.clone();
        drop(pa);
        drop(pb);
        drop(a);
        drop(b);
        for (dir, expected_edge) in [(aa, "right"), (bb, "left")] {
            let app = App::load(dir);
            assert_eq!(app.displayed_edge(), expected_edge);
            assert!(!app.pairing_pending());
            app.validate_pairing_receipt()?;
            assert!(
                app.config_store.is_some()
                    && !app.config.native
                    && !app.config.allow
                    && !app.config.reconnect
            );
        }
        Ok(())
    }
}
