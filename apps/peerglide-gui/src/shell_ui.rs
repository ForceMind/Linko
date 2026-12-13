//! Window shell: unified light/dark title bar, Oink-inspired collapsible device sidebar
//! with inline controls, and clean subpage navigation. Presentation only: every action
//! goes through the existing App methods and their permission, enrollment and worker gates.
//! Motion follows the design budget; nothing here schedules a repeating repaint.
use super::*;
use desktop_style::{tokens, Tone};
use icons::{Direction, Icon};

/// CI sets LINKO_VERSION (commit time, UTC+08:00); local builds fall back to the crate version.
pub(super) const DISPLAY_VERSION: &str = match option_env!("LINKO_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Horizontal inner margin of the sidebar; the collapsed column keeps icons centered.
pub(super) const SIDEBAR_MARGIN: i8 = 10;
const ROW_ICON_X: f32 = 20.0;
const ROW_HEIGHT: f32 = 52.0;
const CAPSULE_HEIGHT: f32 = 26.0;
const LABEL_PADDING: f32 = tokens::ICON_SMALL + tokens::SPACE_SM + 2.0 * tokens::SPACE_MD;
const MIN_FADE_ALPHA: f32 = 0.35;

impl App {
    fn on_home(&self) -> bool {
        matches!(self.page, Page::Devices | Page::Displays)
    }

    /// Title bar: sidebar toggle and brand mark, centered status capsule, quiet safety controls.
    pub(super) fn title_bar(&mut self, ui: &mut egui::Ui, window_width: f32) {
        ui.spacing_mut().item_spacing.x = tokens::SPACE_SM;
        let expanded = self.sidebar_open;
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 34.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                let label = if expanded {
                    "收起侧栏"
                } else {
                    "展开侧栏"
                };
                let toggle = icon_control(ui, Icon::Sidebar, label, false, false, false);
                self.record_layout_control("nav_sidebar", &toggle, ui.clip_rect());
                if toggle.clicked() {
                    self.sidebar_open = !expanded;
                }
                desktop_style::brand_mark(ui);
                ui.label(desktop_style::semibold("屏跃", 15.5));
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 34.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        self.safety_controls(ui);
                        let free = ui.available_rect_before_wrap();
                        self.status_capsule(ui, free, window_width);
                    },
                );
            },
        );
    }

    /// Status capsule centered in the title bar; full explanation lives in hover text.
    fn status_capsule(&mut self, ui: &mut egui::Ui, free: egui::Rect, window_width: f32) {
        let view = self.workspace_view();
        let ctx = ui.ctx().clone();
        let now = ctx.input(|input| input.time);
        self.capsule_motion
            .observe((view.title, view.tone), now, tokens::CAPSULE_SECS);
        let progress = self.capsule_motion.tick(&ctx);
        let (fill, ink) = desktop_style::status_colors(ui.visuals().dark_mode, view.tone);
        let font = egui::FontId::new(12.5, egui::FontFamily::Name("linko-semibold".into()));
        let short = view.short.to_owned();
        let galley = ui.painter().layout_no_wrap(short, font, ink);
        let width = galley.size().x + LABEL_PADDING - 4.0;
        let half = width / 2.0;
        let lowest = free.left() + half;
        let center_x = (window_width / 2.0).clamp(lowest, (free.right() - half).max(lowest));
        let rect = egui::Rect::from_center_size(
            egui::pos2(center_x, free.center().y),
            Vec2::new(width, CAPSULE_HEIGHT),
        );
        let response = ui.interact(
            rect,
            egui::Id::unique("linko-status-capsule"),
            egui::Sense::hover(),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, view.title));
        response.on_hover_text(format!("{}\n{}", view.title, view.detail));
        let mut painter = ui.painter().clone();
        painter.multiply_opacity(view_alpha(progress));
        let scale = motion::capsule_scale(progress);
        let shown = egui::Rect::from_center_size(rect.center(), rect.size() * scale);
        painter.rect_filled(shown, CAPSULE_HEIGHT / 2.0, fill);
        if matches!(view.tone, Tone::Danger) {
            painter.rect_stroke(
                shown,
                CAPSULE_HEIGHT / 2.0,
                egui::Stroke::new(1.5, ink),
                egui::StrokeKind::Inside,
            );
        }
        let glyph = egui::Rect::from_center_size(
            egui::pos2(
                rect.left() + tokens::SPACE_MD - 2.0 + tokens::ICON_SMALL / 2.0,
                rect.center().y,
            ),
            Vec2::splat(14.0),
        );
        let spinning = view.is_waiting() && self.activity_tick_active();
        paint_capsule_glyph(
            &painter,
            glyph,
            ink,
            view.tone,
            spinning,
            motion::spinner_head_for(ui.ctx(), now),
        );
        let text = egui::pos2(glyph.right() + 6.0, rect.center().y - galley.size().y / 2.0);
        painter.galley(text, galley, ink);
    }

    /// Oink-inspired collapsible sidebar: device cards with inline controls, primary action,
    /// contextual settings navigation, and a minimal bottom action bar.
    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui, mix: f32) {
        let alpha = motion::sidebar_label_alpha(mix);
        let expanded = mix >= 0.5;
        let dark = ui.visuals().dark_mode;
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.add_space(6.0);

        ui.push_id("sidebar-body", |ui| {
            if expanded && self.page == Page::Settings {
                self.sidebar_settings_nav(ui, alpha);
            } else {
                self.sidebar_device_list(ui, expanded, alpha, dark);
            }
        });

        let align = if expanded {
            egui::Align::LEFT
        } else {
            egui::Align::Center
        };
        ui.push_id("sidebar-footer", |ui| {
            let layout = egui::Layout::bottom_up(align);
            ui.allocate_ui_with_layout(ui.available_size(), layout, |ui| {
                ui.add_space(2.0);
                if expanded {
                    ui.horizontal(|ui| {
                        self.sidebar_footer_actions(ui, true);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let muted = tokens::faded(tokens::muted_color(dark), alpha);
                            ui.label(RichText::new(DISPLAY_VERSION).size(11.0).color(muted));
                        });
                    });
                } else {
                    self.sidebar_footer_actions(ui, false);
                }
                ui.add_space(4.0);
                let line = tokens::line_color(dark);
                let sep_size = Vec2::new(ui.available_width(), 1.0);
                let (sep, _) = ui.allocate_exact_size(sep_size, egui::Sense::hover());
                ui.painter().line_segment(
                    [sep.left_center(), sep.right_center()],
                    egui::Stroke::new(1.0, line),
                );
            });
        });
    }

    fn sidebar_device_list(&mut self, ui: &mut egui::Ui, expanded: bool, alpha: f32, dark: bool) {
        let registered = self.config.fingerprint.is_some();
        let muted = tokens::faded(tokens::muted_color(dark), alpha);
        if expanded {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(desktop_style::semibold("本机", 11.5).color(muted));
            });
        }
        let local = desktop_ui::local_device_name();
        let local_selected = self.on_home() && (!self.workspace_peer_selected || !registered);
        let (_, local_tone) = self.input_short();
        let local_sub = if self.child.is_some() {
            self.input_short().0
        } else if self.worker_permissions.readiness() == worker_permissions::Readiness::Ready {
            "就绪"
        } else {
            "这台电脑"
        };
        let row = device_row(ui, local, local_sub, local_tone, local_selected, alpha);
        self.record_layout_control("nav_layout", &row, ui.clip_rect());
        if row.clicked() {
            self.workspace_peer_selected = false;
            self.device_tab = DeviceTab::Device;
            self.navigate_to(Page::Displays);
        }
        if row.secondary_clicked() {
            self.workspace_peer_selected = false;
            let at = row
                .interact_pointer_pos()
                .unwrap_or_else(|| row.rect.center());
            self.open_context_menu(ContextMenuTarget::Local, at);
        }
        if expanded {
            self.sidebar_local_chips(ui, alpha);
        }

        ui.add_space(10.0);
        if expanded {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(desktop_style::semibold("已配对设备", 11.5).color(muted));
            });
        }

        if registered {
            let (status, tone) = self.peer_sidebar_status();
            let name = self.config.peer_name.clone();
            let selected = self.on_home() && self.workspace_peer_selected;
            let peer_row = device_row(ui, &name, status, tone, selected, alpha);
            if peer_row.clicked() {
                self.workspace_peer_selected = true;
                self.device_tab = DeviceTab::Device;
                self.navigate_to(Page::Displays);
            }
            if peer_row.secondary_clicked() {
                self.workspace_peer_selected = true;
                let at = peer_row
                    .interact_pointer_pos()
                    .unwrap_or_else(|| peer_row.rect.center());
                self.open_context_menu(ContextMenuTarget::Peer, at);
            }
            if expanded {
                self.sidebar_peer_chips(ui, alpha);
            }
        } else if expanded {
            ui.add_space(2.0);
            let card_bg = tokens::surface_color(dark);
            let line = tokens::line_color(dark);
            egui::Frame::NONE
                .fill(card_bg)
                .stroke(egui::Stroke::new(1.0, line))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("尚未配对其他电脑")
                            .size(13.0)
                            .color(tokens::faded(ui.visuals().text_color(), alpha)),
                    );
                    ui.label(
                        RichText::new("同一局域网，输入 8 位配对码即可建立连接。")
                            .size(11.5)
                            .color(muted),
                    );
                });
        }

        if expanded && self.on_home() {
            ui.add_space(10.0);
            self.sidebar_primary_action(ui, alpha, dark);
        }
    }

    fn peer_sidebar_status(&self) -> (&'static str, Tone) {
        if self.pairing_pending() {
            ("等待确认", Tone::Warning)
        } else if self.stopping.is_some() {
            ("正在断开", Tone::Warning)
        } else if self.connected && self.child.is_some() {
            if self.input_state == Some(WorkerInputState::ControllingRemote) {
                ("跨屏控制中", Tone::Accent)
            } else {
                ("已连接", Tone::Good)
            }
        } else if self.child.is_some() {
            ("连接中", Tone::Accent)
        } else {
            ("未连接", Tone::Neutral)
        }
    }

    fn sidebar_local_chips(&mut self, ui: &mut egui::Ui, alpha: f32) {
        let readiness = self.worker_permissions.readiness();
        let (perm_word, perm_tone) = match readiness {
            worker_permissions::Readiness::Ready => ("权限就绪", Tone::Good),
            worker_permissions::Readiness::Checking => ("检查权限中", Tone::Accent),
            worker_permissions::Readiness::Unchecked => ("检查权限", Tone::Accent),
            _ => ("需授权", Tone::Warning),
        };
        let perm_tip = format!("本机系统权限：{}", readiness.detail());

        let allowed = !self.routed_active && self.config.allow;
        let (recv_word, recv_tone) = if allowed {
            ("允许被控", Tone::Accent)
        } else {
            ("禁止被控", Tone::Neutral)
        };
        let can_toggle_receive = self.idle_writable()
            && self.config.fingerprint.is_some()
            && !self.pairing_pending()
            && !self.routed_active;
        let recv_tip = if can_toggle_receive {
            if allowed {
                "当前允许另一台控制本机（点击切换为禁止）"
            } else {
                "当前禁止另一台控制本机（点击切换为允许）"
            }
        } else if self.config.fingerprint.is_none() {
            "配对设备后可开启「允许被控」"
        } else {
            "会话进行中请停止后再调整接收控制"
        };

        ui.horizontal_wrapped(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            if capability_chip(ui, Icon::Shield, perm_word, perm_tone, alpha)
                .on_hover_text(perm_tip)
                .clicked()
            {
                if readiness == worker_permissions::Readiness::Unchecked
                    && self.native_start_available()
                {
                    self.workspace_action(desktop_state::Action::CheckPermissions);
                } else {
                    self.connection_details_open = false;
                    self.navigate_to(Page::Settings);
                    self.settings_section = SettingsSection::Permissions;
                }
            }
            if capability_chip(ui, Icon::Lock, recv_word, recv_tone, alpha)
                .on_hover_text(recv_tip)
                .clicked()
            {
                if can_toggle_receive {
                    self.config.allow = !self.config.allow;
                    self.native_confirmation = false;
                    self.save();
                } else if self.config.fingerprint.is_some() {
                    self.workspace_peer_selected = true;
                    self.connection_details_open = false;
                    self.device_tab = DeviceTab::Permissions;
                    self.navigate_to(Page::Displays);
                }
            }
        });
    }

    fn sidebar_peer_chips(&mut self, ui: &mut egui::Ui, alpha: f32) {
        let edge_word = format!("在{}", edge_label(self.displayed_edge()));
        let open = self.connection_details_open;
        let details_tone = if open { Tone::Accent } else { Tone::Neutral };
        ui.horizontal_wrapped(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            let _ = capability_chip(ui, Icon::Device, &edge_word, Tone::Neutral, alpha)
                .on_hover_text("拖动右侧画布中的屏幕即可调整相对位置");
            let details = capability_chip_with_id(
                ui,
                Some(workspace_ui::context_control_id("details")),
                Icon::Info,
                "设备详情",
                details_tone,
                alpha,
            )
            .on_hover_text(if open {
                "收起设备详情面板"
            } else {
                "查看连接地址、身份指纹与高级选项"
            });
            self.record_layout_control("workspace_details", &details, ui.clip_rect());
            if details.clicked() {
                self.workspace_peer_selected = true;
                self.navigate_to(Page::Displays);
                self.connection_details_open = !open;
            }
        });
    }

    /// Single primary CTA in the expanded sidebar, plus a compact attention note if needed.
    fn sidebar_primary_action(&mut self, ui: &mut egui::Ui, alpha: f32, dark: bool) {
        let view = self.workspace_view();
        if view.action != desktop_state::Action::None {
            let allowed = self.action_allowed(view.action);
            let width = ui.available_width();
            let button =
                desktop_style::primary(view.action.label()).min_size(Vec2::new(width, 36.0));
            let response = ui
                .add_enabled(
                    allowed && self.dialog.is_none() && self.wizard.is_none(),
                    button,
                )
                .on_hover_text(view.detail);
            self.record_layout_control("primary_action", &response, ui.clip_rect());
            if response.clicked() {
                self.workspace_action(view.action);
            }
        } else if self.child.is_some() {
            let width = ui.available_width();
            let stop = ui.add_sized(Vec2::new(width, 34.0), egui::Button::new("断开连接"));
            if stop.clicked() {
                self.stop();
            }
        }

        if let Some(attention) = self.workspace_attention() {
            ui.add_space(6.0);
            let (fill, ink) = desktop_style::status_colors(dark, attention.tone);
            egui::Frame::NONE
                .fill(tokens::faded(fill, alpha))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        desktop_style::semibold(attention.title, 12.5)
                            .color(tokens::faded(ink, alpha)),
                    );
                    ui.label(
                        RichText::new(attention.detail)
                            .size(11.5)
                            .color(tokens::faded(tokens::muted_color(dark), alpha)),
                    );
                });
        }
    }

    fn sidebar_settings_nav(&mut self, ui: &mut egui::Ui, alpha: f32) {
        let back = icon_control(
            ui,
            Icon::Arrow(Direction::Left),
            "返回设备",
            true,
            false,
            false,
        );
        self.record_layout_control("nav_layout", &back, ui.clip_rect());
        if back.clicked() {
            self.navigate_to(Page::Displays);
        }
        ui.add_space(8.0);
        let muted = tokens::faded(tokens::muted_color(ui.visuals().dark_mode), alpha);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(desktop_style::semibold("设置", 11.5).color(muted));
        });
        for (section, icon, label) in [
            (SettingsSection::General, Icon::Sliders, "常规"),
            (SettingsSection::Permissions, Icon::Shield, "权限与安全"),
            (SettingsSection::Advanced, Icon::Log, "诊断与高级"),
            (SettingsSection::Experimental, Icon::Gesture, "实验功能"),
        ] {
            let selected = self.settings_section == section;
            if sidebar_nav_row(ui, icon, label, selected).clicked() {
                self.settings_section = section;
            }
        }
    }

    /// Minimal Oink-style bottom bar: Add device, Sharing (files/clipboard), Settings.
    fn sidebar_footer_actions(&mut self, ui: &mut egui::Ui, expanded: bool) {
        let registered = self.config.fingerprint.is_some();
        let add_tip = if registered {
            "重新配对设备"
        } else {
            "添加电脑"
        };
        let add = ui.add_enabled(self.idle_writable(), |ui: &mut egui::Ui| {
            icon_control(ui, Icon::Plus, add_tip, false, self.pairing_open, false)
        });
        if add.clicked() {
            self.open_setup();
        }

        let sharing_selected = matches!(self.page, Page::Transfers | Page::Clipboard | Page::Audio);
        let sharing = icon_control(
            ui,
            Icon::Folder,
            "共享（文件与剪贴板）",
            false,
            sharing_selected,
            false,
        );
        self.record_layout_control("nav_sharing", &sharing, ui.clip_rect());
        if sharing.clicked() {
            if sharing_selected {
                self.navigate_to(Page::Displays);
            } else {
                self.navigate_to(Page::Transfers);
            }
        }

        let settings_selected = self.page == Page::Settings;
        let settings = icon_control(
            ui,
            Icon::Sliders,
            if settings_selected {
                "返回设备"
            } else {
                "设置"
            },
            false,
            settings_selected,
            false,
        );
        self.record_layout_control("nav_settings", &settings, ui.clip_rect());
        if settings.clicked() {
            if settings_selected {
                self.navigate_to(Page::Displays);
            } else {
                self.navigate_to(Page::Settings);
                self.device_tab = DeviceTab::Device;
            }
        }
        let _ = expanded;
    }

    /// Back arrow and title of a subpage. The arrow returns to `back`.
    pub(super) fn subpage_header(&mut self, ui: &mut egui::Ui, title: &str, back: Page) {
        ui.horizontal(|ui| {
            if icon_button(ui, Icon::Arrow(Direction::Left), "返回", true).clicked() {
                self.navigate_to(back);
            }
            ui.add_space(4.0);
            ui.heading(desktop_style::heading_text(title));
        });
        ui.add_space(tokens::SPACE_LG);
    }
}

/// Key of a page for the view switch motion; aliases of one view share a key.
pub(super) fn view_key(page: Page) -> u8 {
    match page {
        Page::Devices | Page::Displays => 0,
        Page::Home => 1,
        Page::Transfers | Page::Clipboard | Page::Audio => 2,
        Page::Shortcuts => 3,
        Page::Settings => 4,
        Page::GestureLab | Page::GestureRules => 5,
    }
}

/// Opacity of an arriving view at `progress`, never below the readability floor.
pub(super) fn view_alpha(progress: f32) -> f32 {
    motion::fade_alpha(progress).max(MIN_FADE_ALPHA)
}

/// Framed button with an icon and, when `show_label`, its text. An icon-only button keeps
/// the label as its accessible name and hover text.
pub(super) fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    show_label: bool,
) -> egui::Response {
    icon_control(ui, icon, label, show_label, false, true)
}

fn sidebar_nav_row(ui: &mut egui::Ui, icon: Icon, label: &str, selected: bool) -> egui::Response {
    let size = Vec2::new(ui.available_width(), 34.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        paint_control_surface(ui, &response, rect, selected, false);
        let ink = if selected {
            desktop_style::selection_colors(ui).1
        } else {
            ui.visuals().text_color()
        };
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 18.0, rect.center().y),
            Vec2::splat(15.0),
        );
        icon.paint(ui.painter(), icon_rect, ink);
        let font = if selected {
            egui::FontId::new(13.5, egui::FontFamily::Name("linko-semibold".into()))
        } else {
            egui::FontId::proportional(13.5)
        };
        let galley = ui.painter().layout_no_wrap(label.to_owned(), font, ink);
        ui.painter().galley(
            egui::pos2(
                icon_rect.right() + 9.0,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            ink,
        );
    }
    response
}

fn icon_control(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    show_label: bool,
    selected: bool,
    framed: bool,
) -> egui::Response {
    let ink = if selected {
        desktop_style::selection_colors(ui).1
    } else {
        ui.visuals().text_color()
    };
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galley = if show_label {
        Some(ui.painter().layout_no_wrap(label.to_owned(), font, ink))
    } else {
        None
    };
    let height = ui.spacing().interact_size.y;
    let width = match &galley {
        Some(galley) => galley.size().x + LABEL_PADDING,
        None => height,
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        paint_control_surface(ui, &response, rect, selected, framed);
        let icon_center = if galley.is_some() {
            egui::pos2(
                rect.left() + tokens::SPACE_MD + tokens::ICON_SMALL / 2.0,
                rect.center().y,
            )
        } else {
            rect.center()
        };
        let icon_rect = egui::Rect::from_center_size(icon_center, Vec2::splat(tokens::ICON_SMALL));
        icon.paint(ui.painter(), icon_rect, ink);
        if let Some(galley) = galley {
            let text = egui::pos2(
                icon_rect.right() + tokens::SPACE_SM,
                rect.center().y - galley.size().y / 2.0,
            );
            ui.painter().galley(text, galley, ink);
        }
    }
    if show_label {
        response
    } else {
        response.on_hover_text(label)
    }
}

/// Compact inline capability chip inside the expanded device sidebar.
fn capability_chip(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    tone: Tone,
    alpha: f32,
) -> egui::Response {
    capability_chip_with_id(ui, None, icon, label, tone, alpha)
}

fn capability_chip_with_id(
    ui: &mut egui::Ui,
    fixed_id: Option<egui::Id>,
    icon: Icon,
    label: &str,
    tone: Tone,
    alpha: f32,
) -> egui::Response {
    let (fill, ink) = desktop_style::status_colors(ui.visuals().dark_mode, tone);
    let ink = tokens::faded(ink, alpha);
    let fill = tokens::faded(fill, alpha);
    let font = egui::FontId::proportional(11.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, ink);
    let width = galley.size().x + 12.0 + 18.0;
    let height = 22.0;
    let (rect, response) = if let Some(id) = fixed_id {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
        let response = ui.interact(rect, id, egui::Sense::click());
        (rect, response)
    } else {
        ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::click())
    };
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let hover = motion::hover_mix(
            ui.ctx(),
            response.id.with("chip-hover"),
            response.hovered() && enabled,
        );
        let bg = mix(fill, ui.visuals().widgets.hovered.weak_bg_fill, hover);
        ui.painter().rect_filled(rect, height / 2.0, bg);
        let icon_center = egui::pos2(rect.left() + 12.0, rect.center().y);
        let icon_rect = egui::Rect::from_center_size(icon_center, Vec2::splat(12.0));
        icon.paint(ui.painter(), icon_rect, ink);
        let text = egui::pos2(
            icon_rect.right() + 4.0,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(text, galley, ink);
    }
    response
}

/// One Oink-style sidebar device card: crisp elevated surface when selected, OS/device icon
/// with a cut-out status dot, device name and concise status.
fn device_row(
    ui: &mut egui::Ui,
    name: &str,
    status: &str,
    tone: Tone,
    selected: bool,
    label_alpha: f32,
) -> egui::Response {
    let size = Vec2::new(ui.available_width(), ROW_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("{name} · {status}"))
    });
    if ui.is_rect_visible(rect) {
        let dark = ui.visuals().dark_mode;
        let hovered = response.hovered() && enabled;
        let hover = motion::hover_mix(ui.ctx(), response.id.with("hover"), hovered);
        let select = motion::select_mix(ui.ctx(), response.id.with("select"), selected);
        let rest = egui::Color32::TRANSPARENT;
        let selected_bg = tokens::surface_color(dark);
        let hover_bg = tokens::soft_color(dark);
        let fill = mix(mix(rest, hover_bg, hover), selected_bg, select);
        let painter = ui.painter();
        painter.rect_filled(rect, 11.0, fill);
        if selected {
            painter.rect_stroke(
                rect.shrink(0.5),
                11.0,
                egui::Stroke::new(1.0, tokens::line_color(dark)),
                egui::StrokeKind::Inside,
            );
        } else if response.has_focus() {
            painter.rect_stroke(
                rect.shrink(0.5),
                11.0,
                egui::Stroke::new(1.5, tokens::accent_color(dark)),
                egui::StrokeKind::Inside,
            );
        }

        let ink = if selected {
            tokens::accent_color(dark)
        } else {
            ui.visuals().text_color()
        };
        let icon_center = egui::pos2(rect.left() + ROW_ICON_X, rect.center().y);
        let icon_rect = egui::Rect::from_center_size(icon_center, Vec2::splat(tokens::ICON_MEDIUM));
        Icon::Device.paint(painter, icon_rect, ink);

        let badge = icon_rect.right_bottom() + egui::vec2(-1.0, -2.0);
        let cut = if selected {
            selected_bg
        } else {
            tokens::sidebar_color(dark)
        };
        painter.circle_filled(badge, 4.5, cut);
        painter.circle_filled(badge, 3.0, desktop_style::status_colors(dark, tone).1);

        if label_alpha > 0.0 {
            let mut labels = painter.with_clip_rect(rect.intersect(ui.clip_rect()));
            labels.multiply_opacity(label_alpha);
            let mut title: String = name.chars().take(15).collect();
            if name.chars().nth(15).is_some() {
                title.push('…');
            }
            let title_ink = ui.visuals().text_color();
            let font = egui::FontId::new(13.5, egui::FontFamily::Name("linko-semibold".into()));
            let title = labels.layout_no_wrap(title, font, title_ink);
            let muted = tokens::muted_color(dark);
            let small = egui::FontId::proportional(11.5);
            let status_ink = if matches!(
                tone,
                Tone::Good | Tone::Warning | Tone::Danger | Tone::Accent
            ) {
                desktop_style::status_colors(dark, tone).1
            } else {
                muted
            };
            let status = labels.layout_no_wrap(status.to_owned(), small, status_ink);
            let x = icon_rect.right() + 11.0;
            let title_top = rect.center().y - title.size().y;
            labels.galley(egui::pos2(x, title_top), title, title_ink);
            labels.galley(egui::pos2(x, rect.center().y + 2.0), status, status_ink);
        }
    }
    response.on_hover_text(format!("{name}\n{status}"))
}

/// Hover (M1), selection (M2) and focus feedback shared by the shell controls.
fn paint_control_surface(
    ui: &egui::Ui,
    response: &egui::Response,
    rect: egui::Rect,
    selected: bool,
    framed: bool,
) {
    let ctx = ui.ctx();
    let dark = ui.visuals().dark_mode;
    let widgets = &ui.visuals().widgets;
    let hovered = response.hovered() && ui.is_enabled();
    let hover = motion::hover_mix(ctx, response.id.with("hover"), hovered);
    let select = motion::select_mix(ctx, response.id.with("select"), selected);
    let rest = if framed {
        widgets.inactive.weak_bg_fill
    } else {
        egui::Color32::TRANSPARENT
    };
    let mut fill = mix(rest, widgets.hovered.weak_bg_fill, hover);
    fill = mix(fill, desktop_style::selection_colors(ui).0, select);
    if response.is_pointer_button_down_on() {
        fill = widgets.active.weak_bg_fill;
    }
    let radius = f32::from(tokens::RADIUS_CONTROL);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    let accent = tokens::accent_color(dark);
    let stroke = if response.has_focus() {
        egui::Stroke::new(1.5, accent)
    } else if framed {
        egui::Stroke::new(1.0, mix(tokens::line_color(dark), accent, hover * 0.6))
    } else {
        egui::Stroke::NONE
    };
    painter.rect_stroke(rect.shrink(0.5), radius, stroke, egui::StrokeKind::Inside);
}

/// Shape per tone, so color is never the only cue. Waiting states spin only
/// while an existing activity beat repaints the window.
fn paint_capsule_glyph(
    painter: &egui::Painter,
    rect: egui::Rect,
    ink: egui::Color32,
    tone: Tone,
    spinning: bool,
    spinner_head: usize,
) {
    if spinning {
        icons::paint_spinner(painter, rect, ink, spinner_head);
        return;
    }
    match tone {
        Tone::Good => Icon::Check.paint(painter, rect, ink),
        Tone::Warning | Tone::Danger => Icon::Warning.paint(painter, rect, ink),
        Tone::Accent => {
            painter.circle_filled(rect.center(), rect.width() * 0.22, ink);
        }
        Tone::Neutral => {
            let stroke = egui::Stroke::new(icons::STROKE_WIDTH, ink);
            painter.circle_stroke(rect.center(), rect.width() * 0.25, stroke);
        }
    }
}

/// Blend of two colors, `t` from 0 (`from`) to 1 (`to`).
fn mix(from: egui::Color32, to: egui::Color32, t: f32) -> egui::Color32 {
    let t = motion::unit(t);
    let channel = |a: u8, b: u8| motion::lerp(f32::from(a), f32::from(b), t).round() as u8;
    egui::Color32::from_rgba_premultiplied(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
        channel(from.a(), to.a()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_mix_hits_both_ends_and_clamps() {
        let from = egui::Color32::from_rgb(10, 20, 30);
        let to = egui::Color32::from_rgb(110, 220, 130);
        assert_eq!(mix(from, to, 0.0), from);
        assert_eq!(mix(from, to, 1.0), to);
        assert_eq!(mix(from, to, -2.0), from);
        assert_eq!(mix(from, to, 9.0), to);
        assert_eq!(mix(from, to, 0.5), egui::Color32::from_rgb(60, 120, 80));
    }

    fn run_frames(app: &mut App, ctx: &egui::Context, time: &mut f64, count: usize) {
        for _ in 0..count {
            let input = egui::RawInput {
                time: Some(*time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 800.0),
                )),
                ..Default::default()
            };
            ctx.run_ui(input, |root| app.desktop(root))
                .drop_without_applying_deltas();
            *time += 1.0 / 60.0;
        }
    }

    #[test]
    fn shell_motion_settles_without_periodic_repaint_or_side_effects() -> Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let original = app.config.clone();
        assert!(app.sidebar_open);
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        let mut time = 0.0;
        run_frames(&mut app, &ctx, &mut time, 20);
        let requests = std::sync::Arc::new(AtomicUsize::new(0));
        let observed = std::sync::Arc::clone(&requests);
        ctx.set_request_repaint_callback(move |request| {
            if request.delay < std::time::Duration::from_secs(1) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        });
        // Idle: nothing animates, so nothing asks for another frame.
        run_frames(&mut app, &ctx, &mut time, 60);
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        // Collapse the sidebar and switch view: both play once and then stop.
        app.sidebar_open = false;
        app.navigate_to(Page::Settings);
        run_frames(&mut app, &ctx, &mut time, 60);
        assert!(requests.load(Ordering::SeqCst) > 0, "motion never ran");
        run_frames(&mut app, &ctx, &mut time, 10);
        let settled = requests.load(Ordering::SeqCst);
        run_frames(&mut app, &ctx, &mut time, 120);
        assert_eq!(requests.load(Ordering::SeqCst), settled);
        assert!(app.page == Page::Settings && !app.sidebar_open);
        assert!(app.config == original && app.child.is_none() && !app.pairing_open);
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }

    #[test]
    fn view_switch_keys_group_aliases_and_fade_never_hides_content() {
        assert_eq!(view_key(Page::Devices), view_key(Page::Displays));
        assert_eq!(view_key(Page::Transfers), view_key(Page::Clipboard));
        assert_eq!(view_key(Page::GestureLab), view_key(Page::GestureRules));
        assert_ne!(view_key(Page::Settings), view_key(Page::Displays));
        assert_ne!(view_key(Page::Shortcuts), view_key(Page::Home));
        assert_eq!(view_alpha(0.0), MIN_FADE_ALPHA);
        assert_eq!(view_alpha(1.0), 1.0);
    }

    #[test]
    fn expanded_sidebar_capabilities_and_settings_subnav_stay_safe() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.sidebar_open = true;
        app.config.fingerprint = Some("presentation-only-not-authentication".into());
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        let mut time = 0.0;
        run_frames(&mut app, &ctx, &mut time, 20);
        app.navigate_to(Page::Settings);
        app.settings_section = SettingsSection::Advanced;
        run_frames(&mut app, &ctx, &mut time, 20);
        assert!(app.page == Page::Settings && app.settings_section == SettingsSection::Advanced);
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
}
