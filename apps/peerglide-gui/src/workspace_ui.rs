//! Device-first desktop: spatial canvas and contextual controls; the roster is in the shell.
//! Presentation only; existing permission, enrollment and worker gates own actions.
use super::*;
use desktop_style::{card, tokens, Tone};
use icons::{Direction, Icon};

/// Direction buttons in reading order, each with its arrow.
const EDGES: [(&str, Direction); 4] = [
    ("left", Direction::Left),
    ("right", Direction::Right),
    ("top", Direction::Up),
    ("bottom", Direction::Down),
];
/// Side of the square toolbar buttons and height of the direction buttons, in points.
const CANVAS_BUTTON_SIDE: f32 = 32.0;
/// Opacity of the screens while the layout cannot be edited.
const LOCKED_OPACITY: f32 = 0.68;
/// Radius of a screen status badge at full size, in points.
const BADGE_RADIUS: f32 = 10.0;
/// Height of the canvas chips and their distance from the canvas corner, in points.
const CHIP_HEIGHT: f32 = 24.0;
const CHIP_INSET: f32 = 10.0;
/// Design width that two side-by-side screens are scaled into. A drop only commits outside
/// the local screen plus 10 points (`dropped_edge`), so the screens must leave a real drop
/// zone beside it: at 530 a 920 point window kept about 33 points, now about 79.
const SIDE_BY_SIDE_W: f32 = 700.0;
/// Wide workspaces use the full-width device artwork with space for the central seam.
const WIDE_PAIR_W: f32 = 640.0;
/// Leave a reachable top and bottom drop target outside the local screen's dead zone.
const STACKED_LAYOUT_H: f32 = 680.0;
/// Offsets shorter than this snap instead of rebounding, so a plain click never animates.
const REBOUND_MIN_PX: f32 = 0.5;
/// The pointer must approach a valid landing position before it can snap.
const SNAP_RADIUS: f32 = 28.0;
/// Segments of the filled half of the pending badge.
const HALF_DISC_STEPS: usize = 12;
/// Shown under the direction buttons while the layout is locked without a session.
const LOCKED_NOTE: &str = "当前位置已锁定，暂不能调整方向。";
/// Hover text of the sketch chip; the canvas is never measured display geometry.
const SKETCH_HINT: &str = "仅表示两台主屏的相对方向，不代表真实尺寸。";
/// Height of a context column status row and width of its label, in points.
const CONTEXT_ROW_HEIGHT: f32 = 28.0;
const CONTEXT_LABEL_W: f32 = 60.0;
/// Short word of the connection row's stop button; its name keeps the full action.
const STOP_WORD: &str = "断开";

impl App {
    /// Home view: the screen canvas with a compact action bar. The device list lives
    /// in the sidebar, so the former device and layout pages share this one view; the
    /// layout tab that pairing and setup still select opens this same canvas.
    pub(super) fn compact_workspace(&self) -> bool {
        matches!(self.page, Page::Displays | Page::Devices)
            && !self.sidebar_open
            && !self.pairing_panel.open
            && self.device_tab != DeviceTab::Layout
    }

    pub(super) fn device_workspace(&mut self, ui: &mut egui::Ui) {
        let compact = self.compact_workspace();
        if !compact {
            ui.horizontal_wrapped(|ui| self.workspace_zoom_controls(ui));
        }
        self.workspace_canvas(ui);
        if !compact {
            ui.horizontal_wrapped(|ui| {
                self.workspace_direction_controls(ui);
                ui.small(self.workspace_direction_note());
            });
        }
        self.layout_hint_row(ui);
        self.workspace_device_detail(ui);
    }

    /// Icon-only zoom and layout history buttons; each keeps its name for assistive use.
    fn workspace_zoom_controls(&mut self, ui: &mut egui::Ui) {
        let idle = self.screen_drag.is_none();
        let zoom = self.workspace_zoom;
        if toolbar_button(ui, "zoom-out", Icon::Minus, "缩小视图", idle && zoom > 0.6) {
            self.workspace_zoom = (zoom - 0.2).max(0.6);
        }
        ui.label(format!("{:.0}%", self.workspace_zoom * 100.0));
        if toolbar_button(ui, "zoom-in", Icon::Plus, "放大视图", idle && zoom < 1.0) {
            self.workspace_zoom = (zoom + 0.2).min(1.0);
        }
        if toolbar_button(ui, "zoom-fit", Icon::Fit, "适配视图", idle) {
            self.workspace_zoom = 1.0;
        }
        if self.config.fingerprint.is_some() {
            ui.separator();
            let editable = self.layout_editable() && idle;
            if toolbar_button(
                ui,
                "layout-undo",
                Icon::Arrow(Direction::Left),
                "撤销布局 (Ctrl+Z)",
                editable && !self.layout_undo.is_empty(),
            ) {
                self.undo_edge();
            }
            if toolbar_button(
                ui,
                "layout-redo",
                Icon::Arrow(Direction::Right),
                "重做布局 (Ctrl+Y)",
                editable && !self.layout_redo.is_empty(),
            ) {
                self.redo_edge();
            }
        }
    }

    /// Four arrow buttons with their short direction word. They go through `try_set_edge`
    /// exactly like a drop, and are disabled whenever the layout is locked or being dragged.
    fn workspace_direction_controls(&mut self, ui: &mut egui::Ui) {
        let editable = self.layout_editable() && self.screen_drag.is_none();
        ui.add_enabled_ui(editable, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (side, direction) in EDGES {
                    let word = edge_label(side);
                    let name = format!("另一台在本机{word}");
                    let id = canvas_control_id(side);
                    let selected = self.displayed_edge() == side;
                    let icon = Icon::Arrow(direction);
                    if canvas_button(ui, id, icon, &name, Some(word), selected).clicked() {
                        self.try_set_edge(side);
                    }
                }
            });
        });
    }

    /// One line under the direction buttons. The locked sentence keeps the former layout
    /// page's explanation visible, not only in a hover.
    fn workspace_direction_note(&self) -> &'static str {
        if self.child.is_some() {
            "连接中可在本机控制时调整方向；新布局等待工作进程确认。"
        } else if self.config.fingerprint.is_some() && !self.layout_editable() {
            LOCKED_NOTE
        } else {
            "两台主屏的相对方向；另一端需设置相反方向。"
        }
    }

    fn peer_connection_label(&self) -> &'static str {
        if self.routed_active {
            "正在使用分段布局"
        } else if self.pairing_pending() {
            "核验尚未完成"
        } else if self.stopping.is_some() {
            "正在断开连接"
        } else if self.connected && self.child.is_some() {
            "已连接"
        } else if self.child.is_some() {
            "等待连接"
        } else if self.config.fingerprint.is_some() {
            "尚未连接"
        } else {
            "尚未添加电脑"
        }
    }

    /// Badge and full status of the local screen. An unconfirmed recovery outranks the rest.
    fn local_badge(&self) -> (Badge, &'static str) {
        const UNCONFIRMED: (Badge, &str) = (Badge::RecoveryUnconfirmed, "输入恢复未确认");
        if self.recovery_blocked {
            return UNCONFIRMED;
        }
        match self.child.as_ref().and(self.input_state) {
            Some(WorkerInputState::RecoveryUnconfirmed) => UNCONFIRMED,
            Some(WorkerInputState::Recovering) => (Badge::Recovering, "正在恢复本机输入"),
            Some(WorkerInputState::ReceivingRemote) => (Badge::Receiving, "另一台正在控制本机"),
            _ => (Badge::Local, "本机"),
        }
    }

    /// Badge of the peer screen; its text is the connection label of the context column.
    fn peer_badge(&self) -> (Badge, &'static str) {
        let label = self.peer_connection_label();
        if self.routed_active {
            return (Badge::Offline, label);
        }
        let badge = if self.pairing_pending() {
            Badge::Pending
        } else if self.stopping.is_some() {
            Badge::Stopping
        } else if self.connected && self.child.is_some() {
            if self.input_state == Some(WorkerInputState::ControllingRemote) {
                return (Badge::Controlling, "正在控制另一台");
            }
            Badge::Connected
        } else if self.child.is_some() {
            Badge::Connecting
        } else {
            Badge::Offline
        };
        (badge, label)
    }

    fn workspace_canvas(&mut self, ui: &mut egui::Ui) {
        let registered = self.config.fingerprint.is_some();
        // The remaining viewport already accounts for any recovery banner above the canvas.
        let footer_height = if self.workspace_attention().is_some() {
            176.0
        } else if self.compact_workspace() {
            88.0
        } else {
            124.0
        };
        let visible_height = ui.clip_rect().bottom() - ui.cursor().min.y;
        let height = (visible_height - footer_height).clamp(180.0, 600.0);
        let (canvas, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), height),
            egui::Sense::hover(),
        );
        let compact = self.compact_workspace();
        let mut area = canvas.shrink(20.0);
        if compact {
            // Keep the status and device controls clear of the drag targets.
            area.min.y += 40.0;
        }
        let zoom = self.workspace_zoom;
        let permissions = registered && self.device_tab == DeviceTab::Permissions;
        let card_width = 286.0;
        let arrange = |edge: &str| {
            let (local, peer) = workspace_rects(area, edge, registered, zoom);
            if compact || !permissions || local.center().x == peer.center().x {
                return (local, peer);
            }
            // Reserve space for the open card without changing stored screen positions.
            let half_gap = card_width / 2.0 + 28.0;
            let room = (area.width() / 2.0 - half_gap).max(1.0);
            let size = local.size() * (room / local.width().max(1.0)).min(1.0);
            let offset = (half_gap + size.x / 2.0) * (local.center().x - peer.center().x).signum();
            let delta = egui::vec2(offset, 0.0);
            (
                egui::Rect::from_center_size(area.center() + delta, size),
                egui::Rect::from_center_size(area.center() - delta, size),
            )
        };
        let (local, peer) = arrange(self.displayed_edge());
        let (focused, down, events) =
            ui.input(|i| (i.focused, i.pointer.primary_down(), i.events.clone()));
        let layer = ui.layer_id();
        let own_press = events.iter().all(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } => ui.ctx().layer_id_at(*pos) == Some(layer),
            _ => true,
        });
        let editable = self.layout_editable() && !permissions;
        let interaction_canvas = canvas.intersect(ui.clip_rect());
        if self
            .screen_drag
            .is_some_and(|(_, _, old)| old != interaction_canvas)
        {
            self.screen_drag = None;
        }
        let before = self.screen_drag;
        if let Some(edge) = desktop_ui::update_layout_drag(
            &mut self.screen_drag,
            &events,
            peer,
            local,
            interaction_canvas,
            editable && focused && own_press,
            down,
        ) {
            self.try_set_edge(edge);
        }
        let ended = before.is_some() && self.screen_drag.is_none();
        let released = if ended {
            released_center(before, &events)
                .filter(|center| center.x.is_finite() && center.y.is_finite())
        } else {
            None
        };
        let preview =
            |(_, center, _)| snap_preview(center, area, interaction_canvas, local, peer, zoom);
        let snapped = self.screen_drag.and_then(preview);
        let last_snap = if ended {
            before.and_then(preview)
        } else {
            None
        };
        // A committed direction moves both screens; draw and hit-test the new layout now.
        let (local, peer) = arrange(self.displayed_edge());
        let ctx = ui.ctx().clone();
        let now = ctx.input(|input| input.time);
        let layout = (edge_code(self.displayed_edge()), registered);
        let motion_id = egui::Id::unique("linko-canvas-motion");
        let rest = || CanvasMotion::rest(layout, canvas.min, (local, peer));
        let stored = ctx.data(|data| data.get_temp::<CanvasMotion>(motion_id));
        let mut state = stored.unwrap_or_else(rest);
        let released = if let Some((snap_local, snap_peer)) = last_snap {
            state.local_drawn = snap_local.center() - canvas.min;
            Some(snap_peer.center())
        } else {
            released
        };
        state.retarget(layout, canvas.min, (local, peer), released, now);
        let remaining = state.remaining(&ctx);
        let resting_local = local.translate(state.from_local * remaining);
        let resting_peer = match self.screen_drag {
            Some((_, center, _)) => {
                let lift = if self.desktop_preferences.reduce_motion {
                    1.0
                } else {
                    1.025
                };
                egui::Rect::from_center_size(center, peer.size() * lift)
            }
            None => peer.translate(state.from_peer * remaining),
        };
        let (shown_local, shown_peer) = snapped.unwrap_or((resting_local, resting_peer));
        state.local_drawn = shown_local.center() - canvas.min;
        state.peer_drawn = shown_peer.center() - canvas.min;

        let locked = registered && !self.layout_editable() && self.screen_drag.is_none();
        let painter = ui.painter_at(canvas);
        desktop_style::canvas_wash(&painter, canvas, self.config.dark);
        let mut devices = painter.clone();
        if locked {
            devices.multiply_opacity(LOCKED_OPACITY);
        }
        if registered && !compact {
            let stroke = if snapped.is_some() {
                let ink = tokens::accent_color(self.config.dark);
                egui::Stroke::new(2.5, ink)
            } else {
                ui.visuals().widgets.noninteractive.bg_stroke
            };
            devices.line_segment([shown_local.center(), shown_peer.center()], stroke);
            if snapped.is_some() {
                devices.rect_stroke(
                    shown_peer.expand(2.0),
                    8.0,
                    stroke,
                    egui::StrokeKind::Outside,
                );
            }
        }
        let head = if self.activity_tick_active() {
            motion::spinner_head_for(ui.ctx(), now)
        } else {
            0
        };
        let pop = tokens::BADGE_POP_SECS;
        let (badge, status) = self.local_badge();
        let local_emphasis = badge.has_emphasis()
            || (self.child.is_some() && self.input_state == Some(WorkerInputState::Local));
        state
            .local_badge
            .observe_appearance(local_emphasis, now, pop);
        let local_screen = ScreenView {
            id: ui.scope_id().with("local-screen"),
            target: local,
            shown: shown_local,
            name: desktop_ui::local_device_name(),
            status,
            hint: Some(SKETCH_HINT),
            kind: Some(visual_assets::local_device_kind()),
            selected: !self.workspace_peer_selected || !registered,
            badge,
            badge_scale: motion::badge_scale(state.local_badge.tick(&ctx)),
            spinner_head: head,
        };
        let (local_response, local_frame) = canvas_screen(ui, &devices, local_screen);
        self.record_layout_control("local_screen", &local_response, ui.clip_rect());
        if local_response.clicked() {
            self.workspace_peer_selected = false;
            self.context_menu = None;
            self.connection_details_open = false;
            self.device_tab = if self.device_tab == DeviceTab::Permissions {
                DeviceTab::Device
            } else {
                DeviceTab::Permissions
            };
        }
        let permissions_open =
            self.device_tab == DeviceTab::Permissions && !self.pairing_panel.open;
        let popup_id = context_control_id("local-permissions");
        let popup_mix = motion::expand_amount(ui.ctx(), popup_id, permissions_open);
        if popup_mix > 0.0 {
            let origin = if compact {
                egui::pos2(area.center().x - card_width / 2.0 - 14.0, area.top() + 20.0)
            } else if registered && local.center().x != peer.center().x {
                egui::pos2(area.center().x - card_width / 2.0 - 14.0, local.top())
            } else {
                local.right_top() + egui::vec2(8.0, 0.0)
            };
            let slide = motion::lerp(tokens::VIEW_SLIDE_PX, 0.0, popup_mix);
            let popup = egui::Area::new(popup_id.with("card"))
                .order(egui::Order::Middle)
                .fixed_pos(origin + egui::vec2(0.0, slide))
                .constrain_to(ui.clip_rect())
                .show(ui.ctx(), |ui| {
                    ui.multiply_opacity(popup_mix);
                    ui.add_enabled_ui(permissions_open, |ui| {
                        card(ui).inner_margin(14.0).show(ui, |ui| {
                            ui.set_width(card_width.min((canvas.width() - 36.0).max(1.0)));
                            self.device_permissions(ui);
                        });
                    });
                });
            if permissions_open && !local_response.clicked() && popup.response.clicked_elsewhere() {
                self.device_tab = DeviceTab::Device;
            }
        }
        if local_response.secondary_clicked() {
            self.workspace_peer_selected = false;
            let at = local_response
                .interact_pointer_pos()
                .unwrap_or_else(|| local_response.rect.center());
            self.open_context_menu(ContextMenuTarget::Local, at);
        }
        if registered {
            let (badge, status) = self.peer_badge();
            state
                .peer_badge
                .observe_appearance(badge.has_emphasis(), now, pop);
            let hint = editable.then_some("拖动屏幕、方向键或右键调整");
            let peer_screen = ScreenView {
                id: ui.scope_id().with("peer-screen"),
                target: peer,
                shown: shown_peer,
                name: &self.config.peer_name,
                status,
                hint,
                kind: None,
                selected: self.workspace_peer_selected,
                badge,
                badge_scale: motion::badge_scale(state.peer_badge.tick(&ctx)),
                spinner_head: head,
            };
            let (peer_response, peer_frame) = canvas_screen(ui, &devices, peer_screen);
            if compact && (self.screen_drag.is_none() || snapped.is_some()) {
                paint_screen_seam(
                    &devices,
                    local_frame,
                    peer_frame,
                    self.connected && self.child.is_some() && self.stopping.is_none(),
                    snapped.is_some(),
                    self.config.dark,
                );
            }
            if peer_response.clicked() {
                self.connection_details_open = true;
                self.workspace_peer_selected = true;
                self.context_menu = None;
            }
            if peer_response.secondary_clicked() {
                self.workspace_peer_selected = true;
                let at = peer_response
                    .interact_pointer_pos()
                    .unwrap_or_else(|| peer_response.rect.center());
                self.open_context_menu(ContextMenuTarget::Peer, at);
            }
        } else {
            state.peer_badge.observe_appearance(false, now, pop);
            let add = egui::Rect::from_center_size(
                peer.center() - egui::vec2(0.0, peer.height() * 0.13),
                Vec2::new(peer.width() * 0.92, peer.width() * 0.54),
            );
            let ink = tokens::accent_color(self.config.dark).gamma_multiply(0.58);
            let stroke = egui::Stroke::new(1.5, ink);
            let outline = [
                add.left_top(),
                add.right_top(),
                add.right_bottom(),
                add.left_bottom(),
                add.left_top(),
            ];
            devices.extend(egui::Shape::dashed_line(&outline, stroke, 6.0, 5.0));
            let stem = add.center_bottom();
            let foot = stem + egui::vec2(0.0, add.height() * 0.13);
            devices.line_segment([stem, foot], stroke);
            devices.line_segment(
                [foot - egui::vec2(20.0, 0.0), foot + egui::vec2(20.0, 0.0)],
                stroke,
            );
            ui.add_enabled_ui(self.idle_writable(), |ui| {
                let primary = self.workspace_view().action == desktop_state::Action::AddDevice;
                let label = if primary {
                    "添加另一台电脑"
                } else {
                    "＋"
                };
                let response = ui.put(add, egui::Button::new(label).frame(false));
                if primary && add.height() > 105.0 {
                    let center = add.center() - egui::vec2(0.0, 34.0);
                    let rect = egui::Rect::from_center_size(center, Vec2::splat(22.0));
                    let ink = tokens::accent_color(self.config.dark);
                    devices.circle_filled(center, 17.0, tokens::faded(ink, 0.12));
                    Icon::Plus.paint(&devices, rect, ink);
                }
                self.record_layout_control("add_device", &response, ui.clip_rect());
                if primary {
                    self.record_layout_control("primary_action", &response, ui.clip_rect());
                }
                if response.clicked() {
                    self.open_setup();
                }
            });
        }
        if compact {
            self.canvas_connection(ui, canvas);
        }
        ctx.data_mut(|data| data.insert_temp(motion_id, state));
        if self.compact_workspace() && !locked {
            return;
        }
        let corner = Vec2::splat(CHIP_INSET);
        let sketch = canvas.left_top() + corner;
        canvas_chip(
            ui,
            sketch,
            egui::Align2::LEFT_TOP,
            None,
            "示意",
            SKETCH_HINT,
        );
        if locked {
            let at = canvas.right_top() + egui::vec2(-CHIP_INSET, CHIP_INSET);
            let lock = Some(Icon::Lock);
            canvas_chip(ui, at, egui::Align2::RIGHT_TOP, lock, "已锁定", LOCKED_NOTE);
        }
    }

    /// The canvas title reports actual connection state and exposes the same
    /// guarded enrollment flow as the empty device slot.
    fn canvas_connection(&mut self, ui: &mut egui::Ui, canvas: egui::Rect) {
        let (label, tone) = self.connection_short();
        let label = if label == "未添加" {
            "尚未连接"
        } else {
            label
        };
        let ink = desktop_style::status_colors(self.config.dark, tone).1;
        let painter = ui.painter_at(canvas);
        let font = egui::FontId::new(16.0, egui::FontFamily::Name("linko-semibold".into()));
        let galley = painter.layout_no_wrap(label.to_owned(), font, ui.visuals().text_color());
        let plus = self.config.fingerprint.is_some();
        let width = galley.size().x + 22.0 + if plus { 42.0 } else { 0.0 };
        let center_y = canvas.top() + 29.0;
        let left = canvas.center().x - width / 2.0;
        let dot = egui::pos2(left + 4.0, center_y);
        if tone == Tone::Good {
            painter.circle_filled(dot, 4.5, ink);
        } else {
            value_glyph(
                &painter,
                egui::Rect::from_center_size(dot, Vec2::splat(14.0)),
                ink,
                tone,
            );
        }
        let at = egui::pos2(left + 18.0, center_y - galley.size().y / 2.0);
        let label_size = galley.size();
        painter.galley(at, galley, ui.visuals().text_color());
        let status = ui.interact(
            egui::Rect::from_min_size(at, label_size),
            canvas_control_id("connection-status"),
            egui::Sense::hover(),
        );
        status.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
        status.on_hover_text(self.peer_connection_label());
        if plus {
            let rect = egui::Rect::from_center_size(
                egui::pos2(left + width - 17.0, center_y),
                Vec2::splat(CANVAS_BUTTON_SIDE),
            );
            let response = ui
                .add_enabled_ui(self.idle_writable(), |ui| {
                    ui.put(rect, egui::Button::new("＋").corner_radius(16))
                })
                .inner
                .on_hover_text("添加或重新核验电脑");
            if response.clicked() {
                self.open_setup();
            }
        }
    }

    /// Keep the main action and details entry in view without reserving columns below the canvas.
    fn workspace_device_detail(&mut self, ui: &mut egui::Ui) {
        let compact = self.compact_workspace();
        let view = self.workspace_view();
        if !compact {
            ui.add_space(4.0);
            ui.separator();
        }
        let controls = |ui: &mut egui::Ui, app: &mut Self| {
            if view.action != desktop_state::Action::AddDevice {
                app.context_primary(ui);
            }
            if compact && app.child.is_some() && view.action == desktop_state::Action::None {
                let active = (app.active_mode == Some(SessionMode::Native) || app.routed_active)
                    && app.connected
                    && matches!(
                        app.input_state,
                        Some(
                            WorkerInputState::Local
                                | WorkerInputState::ControllingRemote
                                | WorkerInputState::ReceivingRemote
                        )
                    );
                if active {
                    ui.label("键鼠协同");
                    let input = app.input_short();
                    ui.label(desktop_style::status_text(
                        input.0,
                        app.config.dark,
                        input.1,
                    ));
                    if session_toggle(ui, true, true).clicked() {
                        app.stop();
                    }
                } else if canvas_button(
                    ui,
                    context_control_id("session-toggle"),
                    Icon::Stop,
                    "停止当前会话",
                    Some("停止"),
                    false,
                )
                .clicked()
                {
                    app.stop();
                }
            } else if compact
                && app.child.is_none()
                && view.action == desktop_state::Action::AddDevice
            {
                ui.weak("键鼠协同");
                let _ = session_toggle(ui, false, false);
            }
            let open = app.connection_details_open;
            let label = if open {
                "收起连接详情"
            } else {
                "连接与身份详情"
            };
            let response = canvas_button(
                ui,
                context_control_id("details"),
                Icon::Info,
                label,
                (!compact).then_some("设备详情"),
                open,
            );
            app.record_layout_control("workspace_details", &response, ui.clip_rect());
            if response.clicked() {
                app.connection_details_open = !open;
            }
            if !compact && ui.button("文件与剪贴板").clicked() {
                app.connection_details_open = false;
                app.navigate_to(Page::Transfers);
            }
        };
        if compact {
            let key = context_control_id("control-width");
            let width = ui.ctx().data(|d| d.get_temp::<f32>(key)).unwrap_or(190.0);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) * 0.5).max(0.0));
                let frame = card(ui)
                    .corner_radius(egui::CornerRadius::same(26))
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        controls(ui, self);
                    });
                let actual = frame.response.rect.width();
                if (actual - width).abs() > 0.5 {
                    ui.ctx().data_mut(|d| d.insert_temp(key, actual));
                    ui.ctx().request_repaint();
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| controls(ui, self));
        }
        if let Some(view) = self.workspace_attention() {
            ui.label(desktop_style::status_text(
                view.title,
                self.config.dark,
                view.tone,
            ));
            ui.label(view.detail);
        }
        self.details_drawer(ui);
    }

    /// Connection, input, receive control and local permission rows.
    fn context_rows(&mut self, ui: &mut egui::Ui) {
        let registered = self.config.fingerprint.is_some();
        let running = self.child.is_some();
        let (value, tone) = if self.routed_active {
            let view = self.workspace_view();
            (view.short, view.tone)
        } else {
            self.connection_short()
        };
        let stop_width = if running {
            canvas_button_width(ui, Some(STOP_WORD))
        } else {
            0.0
        };
        let stop = context_row(
            ui,
            ContextRow {
                key: "connection",
                icon: Icon::Link,
                label: "连接",
                value,
                tone,
                full: self.peer_connection_label(),
                trailing: stop_width,
            },
            |ui| {
                if !running {
                    return false;
                }
                let id = context_control_id("stop");
                let word = Some(STOP_WORD);
                let stop = canvas_button(ui, id, Icon::Stop, "停止并断开", word, false);
                stop.clicked()
            },
        );
        if stop {
            self.stop();
        }
        let (value, tone) = self.input_short();
        context_row(
            ui,
            ContextRow {
                key: "input",
                icon: Icon::Keyboard,
                label: "键鼠",
                value,
                tone,
                full: self.input_label(),
                trailing: 0.0,
            },
            |_| (),
        );
        let allowed = !self.routed_active && self.config.allow;
        let (value, tone) = if allowed {
            ("已允许", Tone::Accent)
        } else {
            ("关闭", Tone::Neutral)
        };
        let full = if self.routed_active {
            "分段会话只发送键鼠。"
        } else if allowed {
            "本机接收控制：已允许。另一台的接收许可由它单独设置。"
        } else {
            "本机接收控制：默认关闭。另一台的接收许可由它单独设置。"
        };
        let receive_settings = context_row(
            ui,
            ContextRow {
                key: "receive",
                icon: Icon::Lock,
                label: "接收控制",
                value,
                tone,
                full,
                trailing: CANVAS_BUTTON_SIDE,
            },
            |ui| {
                let id = context_control_id("receive-settings");
                let icon = Icon::Arrow(Direction::Right);
                let shown = ui.add_enabled_ui(registered && !self.routed_active, |ui| {
                    canvas_button(ui, id, icon, "设置本机接收控制", None, false)
                });
                shown.inner.clicked()
            },
        );
        if receive_settings {
            self.connection_details_open = false;
            self.device_tab = DeviceTab::Permissions;
        }
        let readiness = self.worker_permissions.readiness();
        let (value, tone) = match readiness {
            worker_permissions::Readiness::Ready => ("就绪", Tone::Good),
            worker_permissions::Readiness::Checking => ("检查中", Tone::Accent),
            worker_permissions::Readiness::Unchecked => ("需检查", Tone::Accent),
            _ => ("需处理", Tone::Warning),
        };
        let permission_details = context_row(
            ui,
            ContextRow {
                key: "permissions",
                icon: Icon::Shield,
                label: "本机权限",
                value,
                tone,
                full: readiness.detail(),
                trailing: CANVAS_BUTTON_SIDE,
            },
            |ui| {
                let id = context_control_id("permission-details");
                let icon = Icon::Arrow(Direction::Right);
                let details = canvas_button(ui, id, icon, "权限详情", None, false);
                details.clicked()
            },
        );
        if permission_details {
            self.connection_details_open = false;
            self.navigate_to(Page::Settings);
            self.settings_section = SettingsSection::Permissions;
        }
    }

    fn inline_connection_status(&self) -> bool {
        self.compact_workspace()
            && self.connected
            && self.child.is_some()
            && matches!(self.workspace_view().tone, Tone::Good)
            && !self.last_failure
            && !self.peer_wait_expired
            && !self.pairing_pending()
    }

    /// Reserve room beside the canvas for states whose explanation needs to stay visible.
    fn workspace_attention(&self) -> Option<desktop_state::View> {
        let view = self.workspace_view();
        if self.inline_connection_status() {
            return None;
        }
        let needs_attention = matches!(view.tone, Tone::Warning | Tone::Danger)
            || view.action == desktop_state::Action::None
            || self.last_failure
            || self.peer_wait_expired
            || self.pairing_pending();
        needs_attention.then_some(view)
    }

    /// The primary action remains guarded by the current workspace and session state.
    fn context_primary(&mut self, ui: &mut egui::Ui) {
        let view = self.workspace_view();
        let allowed = match view.action {
            desktop_state::Action::AddDevice | desktop_state::Action::Connect => {
                self.idle_writable()
            }
            desktop_state::Action::CheckPermissions | desktop_state::Action::StartInput => {
                self.native_start_available()
            }
            desktop_state::Action::Recovery => true,
            desktop_state::Action::None => false,
        };
        if view.action != desktop_state::Action::None {
            let response = ui
                .add_enabled(
                    allowed && self.dialog.is_none() && self.wizard.is_none(),
                    desktop_style::primary(view.action.label()),
                )
                .on_hover_text(view.detail);
            self.record_layout_control("primary_action", &response, ui.clip_rect());
            if response.clicked() {
                self.workspace_primary_action(view.action);
            }
        }
    }

    /// The inspector overlays the canvas so its status and controls stay reachable.
    fn details_drawer(&mut self, ui: &mut egui::Ui) {
        let id = context_control_id("details-drawer");
        let open = self.connection_details_open;
        let amount = motion::expand_amount(ui.ctx(), id, open);
        if amount <= 0.0 {
            return;
        }
        let clip = ui.clip_rect();
        let width = (clip.width() - 28.0).clamp(1.0, 360.0);
        let slide = motion::lerp(tokens::VIEW_SLIDE_PX, 0.0, amount);
        let origin = egui::pos2(clip.right() - width - 12.0 + slide, clip.top() + 48.0);
        egui::Area::new(id.with("inspector"))
            .order(egui::Order::Middle)
            .fixed_pos(origin)
            .show(ui.ctx(), |ui| {
                ui.multiply_opacity(amount);
                ui.add_enabled_ui(open, |ui| {
                    card(ui).inner_margin(12.0).show(ui, |ui| {
                        ui.set_width((width - 24.0).max(1.0));
                        ui.strong("连接与身份详情");
                        egui::ScrollArea::vertical()
                            .max_height((clip.height() * 0.5).min(350.0))
                            .auto_shrink([false, true])
                            .show(ui, |ui| self.inspector_body(ui, open));
                    });
                });
            });
    }

    fn inspector_body(&mut self, ui: &mut egui::Ui, open: bool) {
        let name = if self.routed_active {
            "分段键鼠"
        } else if self.workspace_peer_selected && self.config.fingerprint.is_some() {
            &self.config.peer_name
        } else {
            desktop_ui::local_device_name()
        };
        ui.strong(name);
        self.selected_device_metadata(ui);
        ui.separator();
        self.context_rows(ui);
        let consent = if self.workspace_peer_selected && self.config.fingerprint.is_some() {
            "另一台的接收许可由它单独设置；开启键鼠仍需本次明确确认。"
        } else {
            "开启键鼠仍需本次明确确认。"
        };
        ui.label(RichText::new(consent).small().weak());
        #[cfg(any(windows, target_os = "macos"))]
        if !self.workspace_peer_selected {
            let enabled = open
                && !self.resource_check_mode
                && !self.quit_check_mode
                && self.layout_report.is_none();
            let can_choose = enabled
                && self.layout_editable()
                && self.active_mode != Some(SessionMode::Native)
                && self.pending_start != Some(SessionMode::Native);
            self.display_inventory
                .ui(ui, enabled, can_choose, &self.wake_ui);
            if enabled {
                let mut editor = std::mem::take(&mut self.route_plan);
                editor.ui(self, ui);
                self.route_plan = editor;
            }
        }
        ui.separator();
        self.connection_details(ui);
        if open {
            let mut profiles = std::mem::take(&mut self.layout_profiles);
            profiles.ui(self, ui);
            self.layout_profiles = profiles;
        }
    }

    fn selected_device_metadata(&self, ui: &mut egui::Ui) {
        let kind = if self.workspace_peer_selected && self.config.fingerprint.is_some() {
            let registration = if self.pairing_pending() {
                "等待另一台回执"
            } else {
                "已登记设备"
            };
            card_metadata(ui, "登记", registration);
            visual_assets::DeviceKind::Unknown
        } else {
            card_metadata(ui, "系统", local_system_name());
            visual_assets::local_device_kind()
        };
        card_metadata(ui, "设备", device_kind_label(kind));
        card_metadata(ui, "会话", self.input_label());
    }

    /// Short word and tone of the connection row, in the order of `peer_connection_label`.
    fn connection_short(&self) -> (&'static str, Tone) {
        if self.pairing_pending() {
            ("待回执", Tone::Warning)
        } else if self.stopping.is_some() {
            ("断开中", Tone::Warning)
        } else if self.connected && self.child.is_some() {
            ("已连接", Tone::Good)
        } else if self.child.is_some() {
            ("连接中", Tone::Accent)
        } else if self.config.fingerprint.is_some() {
            ("未连接", Tone::Neutral)
        } else {
            ("未添加", Tone::Accent)
        }
    }

    /// Short word and tone of the input row, in the order of `input_label`, which stays
    /// the row's hover and accessible name.
    pub(super) fn input_short(&self) -> (&'static str, Tone) {
        if self.recovery_blocked {
            return ("恢复未确认", Tone::Danger);
        }
        if self.stopping.is_some() {
            return ("正在停止", Tone::Warning);
        }
        match self.input_state {
            Some(WorkerInputState::Disabled) | None => ("未开启", Tone::Neutral),
            Some(WorkerInputState::Local) => ("本机控制", Tone::Good),
            Some(WorkerInputState::ControllingRemote) => ("控制另一台", Tone::Accent),
            Some(WorkerInputState::ReceivingRemote) => ("被控制中", Tone::Accent),
            Some(WorkerInputState::Recovering) => ("正在恢复", Tone::Warning),
            Some(WorkerInputState::RecoveryUnconfirmed) => ("恢复未确认", Tone::Danger),
            Some(WorkerInputState::Unavailable) => ("归属未确认", Tone::Warning),
        }
    }

    pub(super) fn open_context_menu(&mut self, target: ContextMenuTarget, pos: egui::Pos2) {
        if self.dialog.is_some() || self.wizard.is_some() || self.pairing_panel.open {
            self.context_menu = None;
            return;
        }
        if target == ContextMenuTarget::Peer && self.config.fingerprint.is_none() {
            self.context_menu = None;
            return;
        }
        self.context_menu = Some(ContextMenu { target, pos });
    }

    /// Context menu shared by canvas screens and sidebar device rows; every action uses the
    /// existing permission, consent, layout-lock and cooperative-stop gates.
    pub(super) fn render_context_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.context_menu else {
            return;
        };
        if self.dialog.is_some()
            || self.wizard.is_some()
            || self.pairing_panel.open
            || (menu.target == ContextMenuTarget::Peer && self.config.fingerprint.is_none())
        {
            self.context_menu = None;
            return;
        }
        let viewport = ctx.viewport_rect();
        let width = 256.0;
        let max_x = (viewport.right() - width - 8.0).max(viewport.left() + 8.0);
        let max_y = (viewport.bottom() - 220.0).max(viewport.top() + 8.0);
        let origin = egui::pos2(
            menu.pos.x.clamp(viewport.left() + 8.0, max_x),
            menu.pos.y.clamp(viewport.top() + 8.0, max_y),
        );
        let mut close = false;
        let area = egui::Area::new(egui::Id::unique("linko-context-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(origin)
            .show(ctx, |ui| {
                card(ui).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(width - 16.0);
                    match menu.target {
                        ContextMenuTarget::Local => {
                            ui.strong(desktop_ui::local_device_name());
                            ui.separator();
                            if ui
                                .add_enabled(
                                    self.native_start_available(),
                                    egui::Button::new("检查本机键鼠权限"),
                                )
                                .clicked()
                            {
                                self.workspace_action(desktop_state::Action::CheckPermissions);
                                close = true;
                            }
                            if ui.button("系统权限设置").clicked() {
                                self.connection_details_open = false;
                                self.navigate_to(Page::Settings);
                                self.settings_section = SettingsSection::Permissions;
                                close = true;
                            }
                            if ui.button("诊断与资料（复制两端摘要）").clicked() {
                                self.connection_details_open = false;
                                self.navigate_to(Page::Settings);
                                self.settings_section = SettingsSection::Advanced;
                                close = true;
                            }
                            ui.separator();
                            if ui.button("紧急恢复本机").clicked() {
                                self.stop();
                                self.gesture_lab.cancel();
                                close = true;
                            }
                        }
                        ContextMenuTarget::Peer => {
                            ui.strong(&self.config.peer_name);
                            ui.separator();
                            let editable = self.layout_editable();
                            ui.add_enabled_ui(editable, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    for (side, direction) in EDGES {
                                        let word = edge_label(side);
                                        let selected = self.displayed_edge() == side;
                                        let id = egui::Id::unique(("linko-menu-edge", side));
                                        let button = canvas_button(
                                            ui,
                                            id,
                                            Icon::Arrow(direction),
                                            word,
                                            Some(word),
                                            selected,
                                        );
                                        if button.clicked() {
                                            self.try_set_edge(side);
                                            close = true;
                                        }
                                    }
                                });
                            });
                            ui.separator();
                            let detail_label = if self.connection_details_open {
                                "收起设备详情"
                            } else {
                                "打开设备详情"
                            };
                            if ui.button(detail_label).clicked() {
                                self.workspace_peer_selected = true;
                                self.navigate_to(Page::Displays);
                                self.connection_details_open = !self.connection_details_open;
                                close = true;
                            }
                            if ui
                                .add_enabled(
                                    self.native_start_available(),
                                    egui::Button::new("开启键鼠协同…"),
                                )
                                .clicked()
                            {
                                self.workspace_action(desktop_state::Action::StartInput);
                                close = true;
                            }
                            if ui
                                .add_enabled(self.idle_writable(), egui::Button::new("仅通信连接"))
                                .clicked()
                            {
                                self.workspace_action(desktop_state::Action::Connect);
                                close = true;
                            }
                            if ui
                                .add_enabled(self.child.is_some(), egui::Button::new("停止协同"))
                                .clicked()
                            {
                                self.stop();
                                close = true;
                            }
                            ui.separator();
                            if ui
                                .add_enabled(
                                    self.idle_writable(),
                                    egui::Button::new("重新核验设备"),
                                )
                                .clicked()
                            {
                                self.open_setup();
                                close = true;
                            }
                        }
                    }
                });
            });
        let menu_rect = area.response.rect;
        let clicked_outside = ctx.input(|input| {
            input.pointer.primary_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_none_or(|pos| !menu_rect.contains(pos))
        });
        if close || clicked_outside {
            self.context_menu = None;
        }
    }
}

/// Session switch is an action on the currently running worker, never a
/// preference or a shortcut around the explicit start confirmation.
fn session_toggle(ui: &mut egui::Ui, running: bool, enabled: bool) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(38.0, 22.0), egui::Sense::hover());
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            ui.interact(
                rect,
                context_control_id("session-toggle"),
                egui::Sense::click(),
            )
        })
        .inner;
    let name = if running {
        "停止键鼠协同"
    } else {
        "键鼠协同尚未开启"
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let fill = if running {
        tokens::accent_color(ui.visuals().dark_mode)
    } else {
        tokens::line_color(ui.visuals().dark_mode)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 11.0, fill);
    let offset = if running { 8.0 } else { -8.0 };
    painter.circle_filled(
        rect.center() + egui::vec2(offset, 0.0),
        8.0,
        egui::Color32::WHITE,
    );
    if response.has_focus() {
        let stroke = egui::Stroke::new(2.0, tokens::accent_color(ui.visuals().dark_mode));
        painter.rect_stroke(rect.expand(2.0), 13.0, stroke, egui::StrokeKind::Outside);
    }
    response.on_hover_text(name)
}

fn local_system_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "系统信息未知"
    }
}

fn device_kind_label(kind: visual_assets::DeviceKind) -> &'static str {
    match kind {
        visual_assets::DeviceKind::Laptop => "笔记本电脑",
        visual_assets::DeviceKind::Desktop => "台式电脑",
        visual_assets::DeviceKind::Unknown => "类型未识别",
    }
}

fn generic_device_symbol(
    painter: &egui::Painter,
    rect: egui::Rect,
    ink: egui::Color32,
    surface: egui::Color32,
) {
    let size = rect.size();
    let stroke = egui::Stroke::new((size.y * 0.018).clamp(1.0, 3.0), ink);
    let screen_size = egui::vec2(size.x * 0.83, size.y * 0.68);
    let rear = egui::Rect::from_min_size(rect.min + size * 0.035, screen_size);
    let front = egui::Rect::from_min_size(rect.min + size * 0.15, screen_size);
    let radius = (size.y * 0.035).clamp(1.0, 6.0);
    painter.rect_filled(rear, radius, surface);
    painter.rect_stroke(rear, radius, stroke, egui::StrokeKind::Inside);
    painter.rect_filled(front, radius, ink);

    let panel = front.shrink(stroke.width * 1.7);
    if !panel.is_positive() {
        return;
    }
    let sky = egui::Color32::from_rgb(190, 204, 245);
    let ridge = egui::Color32::from_rgb(129, 150, 212);
    painter.rect_filled(panel, (radius - stroke.width).max(0.0), sky);
    painter.add(egui::Shape::convex_polygon(
        vec![
            panel.left_bottom(),
            egui::pos2(panel.center().x, panel.top() + panel.height() * 0.24),
            panel.right_bottom(),
        ],
        ridge,
        egui::Stroke::NONE,
    ));
}

fn card_metadata(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 20.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            desktop_ui::left_text_slot(ui, 38.0, 20.0, RichText::new(label).size(12.0).weak());
            ui.add(egui::Label::new(RichText::new(value).size(13.0)).truncate())
                .on_hover_text(value);
        },
    );
}

/// One status row of the context column.
struct ContextRow<'a> {
    /// Fixed key of the row's id.
    key: &'static str,
    icon: Icon,
    label: &'static str,
    value: &'a str,
    tone: Tone,
    /// Full sentence: the hover text and, after the label, the accessible name.
    full: &'a str,
    /// Width kept free at the end of the row for its control.
    trailing: f32,
}

/// Category icon, label, then a value shape and short word. The hover and accessible name
/// carry the full sentence; `trailing` adds the row's optional control at its end.
fn context_row<R>(
    ui: &mut egui::Ui,
    row: ContextRow<'_>,
    trailing: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let size = Vec2::new(ui.available_width(), CONTEXT_ROW_HEIGHT);
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    let shown = ui.allocate_ui_with_layout(size, layout, |ui| {
        let dark = ui.visuals().dark_mode;
        let muted = tokens::muted_color(dark);
        let ink = desktop_style::status_colors(dark, row.tone).1;
        let icon_size = Vec2::splat(tokens::ICON_SMALL);
        let (icon_rect, _) = ui.allocate_exact_size(icon_size, egui::Sense::hover());
        row.icon.paint(ui.painter(), icon_rect, muted);
        let label = RichText::new(row.label).size(13.0).color(muted);
        desktop_ui::left_text_slot(ui, CONTEXT_LABEL_W, CONTEXT_ROW_HEIGHT, label);
        let (glyph_rect, _) = ui.allocate_exact_size(icon_size, egui::Sense::hover());
        value_glyph(ui.painter(), glyph_rect.shrink(2.0), ink, row.tone);
        let reserve = if row.trailing > 0.0 {
            row.trailing + ui.spacing().item_spacing.x
        } else {
            0.0
        };
        let width = (ui.available_width() - reserve).max(1.0);
        let value = RichText::new(row.value).size(14.0).color(ink);
        let value = desktop_ui::left_text_slot(ui, width, CONTEXT_ROW_HEIGHT, value);
        let result = trailing(ui);
        (icon_rect.union(value.rect), result)
    });
    let (info, result) = shown.inner;
    let response = ui.interact(info, context_control_id(row.key), egui::Sense::hover());
    let name = format!("{}：{}", row.label, row.full);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
    response.on_hover_text(row.full);
    result
}

/// Shape per tone of a row value, so color is never the only cue (spec 4.3).
fn value_glyph(painter: &egui::Painter, rect: egui::Rect, ink: egui::Color32, tone: Tone) {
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

/// Fixed id of a context column control or row, for tests, assistive tools and motion.
fn context_control_id(key: &str) -> egui::Id {
    egui::Id::unique(("linko-context", key))
}

/// Width `canvas_button` takes with `text`, so a row can keep that room free.
fn canvas_button_width(ui: &egui::Ui, text: Option<&str>) -> f32 {
    let Some(text) = text else {
        return CANVAS_BUTTON_SIDE;
    };
    let font = egui::FontId::proportional(13.0);
    let ink = ui.visuals().text_color();
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, ink);
    galley.size().x + tokens::ICON_SMALL + 3.0 * tokens::SPACE_SM
}

/// Status badge on a canvas screen: one shape per state, so color only supports it
/// (spec 4.3). The full status stays in the screen's accessible name and hover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Badge {
    Local,
    Connected,
    Offline,
    Connecting,
    Stopping,
    Pending,
    Controlling,
    Receiving,
    Recovering,
    RecoveryUnconfirmed,
}

impl Badge {
    fn has_emphasis(self) -> bool {
        matches!(
            self,
            Badge::Connected | Badge::Controlling | Badge::Receiving | Badge::RecoveryUnconfirmed
        )
    }

    fn tone(self) -> Tone {
        match self {
            Badge::Local | Badge::Connecting => Tone::Accent,
            Badge::Controlling | Badge::Receiving => Tone::Accent,
            Badge::Connected => Tone::Good,
            Badge::Offline => Tone::Neutral,
            Badge::Stopping | Badge::Pending | Badge::Recovering => Tone::Warning,
            Badge::RecoveryUnconfirmed => Tone::Danger,
        }
    }
}

/// Canvas motion kept in egui's temporary memory under one fixed id: the M7 rebound of
/// both screens and the M6 badge pops. Constant size; finished motion asks for no repaint.
#[derive(Clone)]
struct CanvasMotion {
    /// Direction code and registration the screens were last laid out for.
    layout: (u8, bool),
    /// Centers drawn last frame, relative to the canvas corner so scrolling never animates.
    local_drawn: Vec2,
    peer_drawn: Vec2,
    /// Offsets from the target at the start of the rebound; they shrink to zero.
    from_local: Vec2,
    from_peer: Vec2,
    rebound: motion::OneShot,
    local_badge: motion::Retrigger<bool>,
    peer_badge: motion::Retrigger<bool>,
}

impl CanvasMotion {
    fn rest(layout: (u8, bool), origin: egui::Pos2, targets: (egui::Rect, egui::Rect)) -> Self {
        let (local, peer) = targets;
        Self {
            layout,
            local_drawn: local.center() - origin,
            peer_drawn: peer.center() - origin,
            from_local: Vec2::ZERO,
            from_peer: Vec2::ZERO,
            rebound: motion::OneShot::finished(),
            local_badge: motion::Retrigger::default(),
            peer_badge: motion::Retrigger::default(),
        }
    }

    /// Start the rebound when a drag ended (`released` is where the dragged screen was let
    /// go) or the laid-out direction changed. Both screens glide from where they were drawn.
    fn retarget(
        &mut self,
        layout: (u8, bool),
        origin: egui::Pos2,
        targets: (egui::Rect, egui::Rect),
        released: Option<egui::Pos2>,
        now: f64,
    ) {
        let (local, peer) = targets;
        let from_local = origin + self.local_drawn - local.center();
        let from_peer = match released {
            Some(center) => center - peer.center(),
            None => origin + self.peer_drawn - peer.center(),
        };
        let moved = released.is_some() || layout != self.layout;
        self.layout = layout;
        if moved && from_local.length().max(from_peer.length()) > REBOUND_MIN_PX {
            self.from_local = from_local;
            self.from_peer = from_peer;
            self.rebound = motion::OneShot::start(now, tokens::REBOUND_SECS);
        }
    }

    /// Remaining share of the rebound offsets. Requests a repaint only while it plays.
    fn remaining(&self, ctx: &egui::Context) -> f32 {
        1.0 - motion::cubic_out(self.rebound.tick(ctx))
    }
}

/// Everything one canvas screen needs for a frame.
struct ScreenView<'a> {
    id: egui::Id,
    /// Laid-out rectangle; clicks and focus use it, never the animated one.
    target: egui::Rect,
    shown: egui::Rect,
    name: &'a str,
    status: &'a str,
    hint: Option<&'a str>,
    kind: Option<visual_assets::DeviceKind>,
    selected: bool,
    badge: Badge,
    badge_scale: f32,
    spinner_head: usize,
}

/// Paint one screen with its selection ring (M2), focus ring and status badge, as a
/// focusable button named after the device and its status.
fn canvas_screen(
    ui: &egui::Ui,
    painter: &egui::Painter,
    view: ScreenView<'_>,
) -> (egui::Response, egui::Rect) {
    let response = ui.interact(view.target, view.id, egui::Sense::click());
    let label = format!("{} · {}", view.name, view.status);
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &label));
    let selected = view.selected && (response.hovered() || response.has_focus());
    let ring = motion::select_mix(ui.ctx(), view.id.with("select"), selected);
    let focused = response.has_focus();
    let frame = draw_workspace_device(ui, painter, view.shown, view.name, view.kind, ring, focused);
    let badge = (view.badge, view.badge_scale, view.spinner_head);
    if !matches!(view.badge, Badge::Local | Badge::Connected) {
        paint_badge(painter, frame.right_top(), badge, ui.visuals());
    }
    let hover = match view.hint {
        Some(hint) => format!("{label}\n{hint}"),
        None => label,
    };
    (response.on_hover_text(hover), frame)
}

/// Mark the two facing display edges and the safe connecting path. Keep the
/// disconnected seam muted, so a spatial arrangement alone never implies a
/// running input session.
fn paint_screen_seam(
    painter: &egui::Painter,
    local: egui::Rect,
    peer: egui::Rect,
    connected: bool,
    snapping: bool,
    dark: bool,
) {
    let delta = peer.center() - local.center();
    let horizontal = delta.x.abs() >= delta.y.abs();
    let (a, b, axis) = if horizontal {
        let y = (local.center().y + peer.center().y) * 0.5;
        let a = if delta.x >= 0.0 {
            local.right()
        } else {
            local.left()
        };
        let b = if delta.x >= 0.0 {
            peer.left()
        } else {
            peer.right()
        };
        (
            egui::pos2(a, y.clamp(local.top(), local.bottom())),
            egui::pos2(b, y.clamp(peer.top(), peer.bottom())),
            egui::vec2(1.0, 0.0),
        )
    } else {
        let x = (local.center().x + peer.center().x) * 0.5;
        let a = if delta.y >= 0.0 {
            local.bottom()
        } else {
            local.top()
        };
        let b = if delta.y >= 0.0 {
            peer.top()
        } else {
            peer.bottom()
        };
        (
            egui::pos2(x.clamp(local.left(), local.right()), a),
            egui::pos2(x.clamp(peer.left(), peer.right()), b),
            egui::vec2(0.0, 1.0),
        )
    };
    let ink = if connected || snapping {
        tokens::accent_color(dark)
    } else {
        tokens::muted_color(dark)
    };
    let normal = egui::vec2(-axis.y, axis.x);
    let marker = normal * 12.0;
    let mid = a.lerp(b, 0.5);
    painter.line_segment([a, b], egui::Stroke::new(1.3, ink));
    for point in [a, b] {
        painter.line_segment(
            [point - marker, point + marker],
            egui::Stroke::new(if snapping { 5.0 } else { 3.0 }, ink),
        );
    }
    let fill = if dark {
        egui::Color32::from_rgb(40, 39, 54)
    } else {
        egui::Color32::WHITE
    };
    painter.circle_filled(
        mid + egui::vec2(0.0, 2.0),
        13.0,
        egui::Color32::from_black_alpha(12),
    );
    painter.circle_filled(mid, 13.0, fill);
    painter.circle_stroke(mid, 13.0, egui::Stroke::new(1.0, tokens::line_color(dark)));
    let stroke = egui::Stroke::new(1.6, ink);
    let start = mid - axis * 6.0;
    let end = mid + axis * 6.0;
    painter.line_segment([start, end], stroke);
    for (tip, inward) in [(start, axis), (end, -axis)] {
        painter.line_segment([tip, tip + inward * 3.5 + normal * 3.5], stroke);
        painter.line_segment([tip, tip + inward * 3.5 - normal * 3.5], stroke);
    }
}

/// Badge disc at `center` with a cut-out ring in the surface color. `badge` carries the
/// state, the M6 scale and the spinner cell, which only moves on existing beats.
fn paint_badge(
    painter: &egui::Painter,
    center: egui::Pos2,
    badge: (Badge, f32, usize),
    visuals: &egui::Visuals,
) {
    let (badge, scale, head) = badge;
    let radius = BADGE_RADIUS * scale;
    let (fill, ink) = desktop_style::status_colors(visuals.dark_mode, badge.tone());
    // Danger is a solid red disc, so it reads as different even without color vision.
    let (disc, glyph) = match badge.tone() {
        Tone::Danger => (ink, visuals.window_fill),
        _ => (fill, ink),
    };
    painter.circle_filled(center, radius + 2.0 * scale, visuals.window_fill);
    painter.circle_filled(center, radius, disc);
    let rect = egui::Rect::from_center_size(center, Vec2::splat(radius * 1.4));
    let stroke = egui::Stroke::new(icons::STROKE_WIDTH, glyph);
    match badge {
        Badge::Local => {
            painter.circle_stroke(center, radius * 0.5, stroke);
            painter.circle_filled(center, radius * 0.2, glyph);
        }
        Badge::Connected => {
            painter.circle_filled(center, radius * 0.45, glyph);
        }
        Badge::Offline => {
            painter.circle_stroke(center, radius * 0.45, stroke);
        }
        Badge::Connecting => icons::paint_spinner(painter, rect, glyph, head),
        Badge::Stopping => Icon::Stop.paint(painter, rect, glyph),
        Badge::Pending => paint_half_disc(painter, center, radius * 0.5, glyph),
        Badge::Controlling => Icon::Arrow(Direction::Right).paint(painter, rect, glyph),
        Badge::Receiving => Icon::Arrow(Direction::Left).paint(painter, rect, glyph),
        Badge::Recovering => Icon::Recover.paint(painter, rect, glyph),
        Badge::RecoveryUnconfirmed => Icon::Warning.paint(painter, rect, glyph),
    }
}

/// Ring with its left half filled: started but not finished, as a pending receipt.
fn paint_half_disc(painter: &egui::Painter, center: egui::Pos2, radius: f32, ink: egui::Color32) {
    let mut points = Vec::with_capacity(HALF_DISC_STEPS + 1);
    for step in 0..=HALF_DISC_STEPS {
        let turn = step as f32 / HALF_DISC_STEPS as f32;
        let angle = std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * turn;
        points.push(center + Vec2::angled(angle) * radius);
    }
    painter.add(egui::Shape::convex_polygon(points, ink, egui::Stroke::NONE));
    painter.circle_stroke(center, radius, egui::Stroke::new(icons::STROKE_WIDTH, ink));
}

/// Short labelled chip on the canvas; its hover and accessible description add the sentence.
fn canvas_chip(
    ui: &egui::Ui,
    anchor: egui::Pos2,
    align: egui::Align2,
    icon: Option<Icon>,
    text: &str,
    hint: &str,
) {
    let (fill, ink) = desktop_style::status_colors(ui.visuals().dark_mode, Tone::Neutral);
    let painter = ui.painter();
    let font = egui::FontId::proportional(12.0);
    let galley = painter.layout_no_wrap(text.to_owned(), font, ink);
    let glyph = icon.map_or(0.0, |_| tokens::ICON_SMALL + tokens::SPACE_XS);
    let width = galley.size().x + glyph + 2.0 * tokens::SPACE_SM;
    let rect = align.anchor_size(anchor, Vec2::new(width, CHIP_HEIGHT));
    let id = egui::Id::unique(("linko-canvas-chip", text));
    let response = ui.interact(rect, id, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    painter.rect_filled(rect, CHIP_HEIGHT / 2.0, fill);
    let mut x = rect.left() + tokens::SPACE_SM;
    if let Some(icon) = icon {
        let at = egui::pos2(x, rect.center().y - tokens::ICON_SMALL / 2.0);
        let icon_rect = egui::Rect::from_min_size(at, Vec2::splat(tokens::ICON_SMALL));
        icon.paint(painter, icon_rect, ink);
        x += glyph;
    }
    let text_at = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
    painter.galley(text_at, galley, ink);
    response.on_hover_text(hint);
}

/// Fixed id of a canvas control, so tests and assistive tools can find it and egui's
/// animation table keeps one entry per control.
fn canvas_control_id(key: &str) -> egui::Id {
    egui::Id::unique(("linko-canvas", key))
}

fn edge_code(edge: &str) -> u8 {
    match edge {
        "left" => 0,
        "right" => 1,
        "top" => 2,
        "bottom" => 3,
        _ => 4,
    }
}

/// Where a just-ended drag left the dragged screen: its center after this frame's moves.
fn released_center(
    draft: Option<(Vec2, egui::Pos2, egui::Rect)>,
    events: &[egui::Event],
) -> Option<egui::Pos2> {
    let (offset, mut center, _) = draft?;
    for event in events {
        let pos = match *event {
            egui::Event::PointerMoved(pos) => pos,
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                ..
            } => pos,
            _ => continue,
        };
        center = pos - offset;
    }
    Some(center)
}

/// Icon-only toolbar button with a fixed id. Returns true when clicked.
fn toolbar_button(
    ui: &mut egui::Ui,
    key: &'static str,
    icon: Icon,
    name: &str,
    enabled: bool,
) -> bool {
    let id = canvas_control_id(key);
    let shown = ui.add_enabled_ui(enabled, |ui| canvas_button(ui, id, icon, name, None, false));
    shown.inner.clicked()
}

/// Framed canvas button: an icon, optionally a short word, and `name` as its accessible
/// name and hover text. Hover and selection fade with M1 and M2; focus shows a 2px ring.
fn canvas_button(
    ui: &mut egui::Ui,
    id: egui::Id,
    icon: Icon,
    name: &str,
    text: Option<&str>,
    selected: bool,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let ink = if !enabled {
        ui.visuals().weak_text_color()
    } else if selected {
        desktop_style::selection_colors(ui).1
    } else {
        ui.visuals().text_color()
    };
    let galley = text.map(|text| {
        let font = egui::FontId::proportional(13.0);
        ui.painter().layout_no_wrap(text.to_owned(), font, ink)
    });
    let width = match &galley {
        Some(galley) => galley.size().x + tokens::ICON_SMALL + 3.0 * tokens::SPACE_SM,
        None => CANVAS_BUTTON_SIDE,
    };
    let size = Vec2::new(width, CANVAS_BUTTON_SIDE);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let response = ui.interact(rect, id, egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    if ui.is_rect_visible(rect) {
        paint_canvas_button(ui, &response, selected);
        let icon_size = Vec2::splat(tokens::ICON_SMALL);
        let icon_rect = if galley.is_some() {
            let left = rect.left() + tokens::SPACE_SM;
            let top = rect.center().y - tokens::ICON_SMALL / 2.0;
            egui::Rect::from_min_size(egui::pos2(left, top), icon_size)
        } else {
            egui::Rect::from_center_size(rect.center(), icon_size)
        };
        icon.paint(ui.painter(), icon_rect, ink);
        if let Some(galley) = galley {
            let text_at = egui::pos2(
                icon_rect.right() + tokens::SPACE_SM,
                rect.center().y - galley.size().y / 2.0,
            );
            ui.painter().galley(text_at, galley, ink);
        }
    }
    response.on_hover_text(name)
}

fn paint_canvas_button(ui: &egui::Ui, response: &egui::Response, selected: bool) {
    let ctx = ui.ctx();
    let dark = ui.visuals().dark_mode;
    let hovered = response.hovered() && ui.is_enabled();
    let hover = motion::hover_mix(ctx, response.id.with("hover"), hovered);
    let select = motion::select_mix(ctx, response.id.with("select"), selected);
    let widgets = &ui.visuals().widgets;
    let radius = f32::from(tokens::RADIUS_CONTROL);
    let rect = response.rect;
    let painter = ui.painter();
    painter.rect_filled(rect, radius, widgets.inactive.weak_bg_fill);
    let hovered_fill = tokens::faded(widgets.hovered.weak_bg_fill, hover);
    painter.rect_filled(rect, radius, hovered_fill);
    let selected_fill = tokens::faded(desktop_style::selection_colors(ui).0, select);
    painter.rect_filled(rect, radius, selected_fill);
    let accent = tokens::accent_color(dark);
    let stroke = if response.has_focus() {
        egui::Stroke::new(2.0, accent)
    } else if selected {
        egui::Stroke::new(1.0, tokens::faded(accent, select))
    } else {
        egui::Stroke::new(1.0, tokens::line_color(dark))
    };
    painter.rect_stroke(rect.shrink(0.5), radius, stroke, egui::StrokeKind::Inside);
}

/// Paint one illustrated screen and its name. `ring` is the M2 selection amount and
/// `focused` adds the keyboard focus ring. Returns the frame the rings follow, where the
/// status badge sits on the top right corner.
fn draw_workspace_device(
    ui: &egui::Ui,
    painter: &egui::Painter,
    node: egui::Rect,
    name: &str,
    kind: Option<visual_assets::DeviceKind>,
    ring: f32,
    focused: bool,
) -> egui::Rect {
    let label_height = (node.height() * 0.20).min(40.0);
    let image_area =
        egui::Rect::from_min_max(node.min, egui::pos2(node.max.x, node.max.y - label_height));
    let local = kind.is_some();
    let artwork = match kind {
        None => visual_assets::peer_screen(ui.ctx()),
        Some(visual_assets::DeviceKind::Unknown) => {
            visual_assets::device_art(ui.ctx(), visual_assets::DeviceKind::Laptop)
        }
        Some(kind) => visual_assets::device_art(ui.ctx(), kind),
    };
    let kind = kind.unwrap_or(visual_assets::DeviceKind::Desktop);
    let aspect = artwork.as_ref().map_or(4.0 / 3.0, |asset| asset.aspect);
    let illustration_scale = match kind {
        visual_assets::DeviceKind::Laptop => 0.94,
        visual_assets::DeviceKind::Desktop => 1.0,
        visual_assets::DeviceKind::Unknown => 0.94,
    };
    let width = image_area.width().min(image_area.height() * aspect) * illustration_scale;
    let size = Vec2::new(width, width / aspect);
    let image_rect = egui::Rect::from_center_size(
        egui::pos2(image_area.center().x, image_area.max.y - size.y / 2.0),
        size,
    );
    let selected_frame = if artwork.is_none() {
        image_rect.shrink(5.0)
    } else if kind == visual_assets::DeviceKind::Desktop {
        egui::Rect::from_min_max(
            image_rect.min,
            egui::pos2(
                image_rect.max.x,
                image_rect.min.y + image_rect.height() * 0.79,
            ),
        )
    } else {
        egui::Rect::from_min_max(
            image_rect.min + egui::vec2(image_rect.width() * 0.07, 0.0),
            egui::pos2(
                image_rect.max.x - image_rect.width() * 0.07,
                image_rect.min.y + image_rect.height() * 0.83,
            ),
        )
    };
    let accent = ui.visuals().selection.bg_fill;
    if ring > 0.0 {
        let wash = egui::Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 18);
        painter.rect_filled(selected_frame.expand(5.0), 8.0, tokens::faded(wash, ring));
    }
    if let Some(artwork) = artwork {
        painter.image(
            artwork.texture.id(),
            image_rect,
            artwork.uv,
            egui::Color32::WHITE,
        );
    } else {
        // A stand-free silhouette shows display placement without claiming a device type.
        generic_device_symbol(
            painter,
            image_rect.shrink(4.0),
            ui.visuals().weak_text_color(),
            ui.visuals().window_fill,
        );
    }
    if ring > 0.0 {
        let stroke = egui::Stroke::new(2.0, tokens::faded(accent, ring));
        let ring_rect = selected_frame.expand(3.0);
        painter.rect_stroke(ring_rect, 7.0, stroke, egui::StrokeKind::Inside);
    }
    if focused {
        let stroke = egui::Stroke::new(2.0, tokens::accent_color(ui.visuals().dark_mode));
        let focus_rect = selected_frame.expand(7.0);
        painter.rect_stroke(focus_rect, 9.0, stroke, egui::StrokeKind::Outside);
    }
    if label_height >= 22.0 {
        let labels = painter.with_clip_rect(node);
        let title = labels.layout_no_wrap(
            name.chars().take(24).collect(),
            egui::FontId::new(15.0, egui::FontFamily::Name("linko-semibold".into())),
            ui.visuals().text_color(),
        );
        let title_rect = egui::Align2::CENTER_TOP.anchor_size(
            egui::pos2(node.center().x, image_area.max.y + 5.0),
            title.size(),
        );
        if local && title_rect.right() + 52.0 <= node.right() {
            let (fill, ink) = desktop_style::selection_colors(ui);
            let badge = egui::Rect::from_min_size(
                egui::pos2(title_rect.right() + 9.0, title_rect.center().y - 10.0),
                egui::vec2(43.0, 20.0),
            );
            labels.rect_filled(badge, 10.0, fill);
            labels.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                "本机",
                egui::FontId::proportional(11.5),
                ink,
            );
        }
        if node.contains_rect(title_rect) {
            labels.galley(title_rect.min, title, ui.visuals().text_color());
        }
    }
    selected_frame
}

fn workspace_rects(
    canvas: egui::Rect,
    edge: &str,
    paired: bool,
    zoom: f32,
) -> (egui::Rect, egui::Rect) {
    let vertical = paired && matches!(edge, "top" | "bottom");
    let height_budget = if vertical { STACKED_LAYOUT_H } else { 240.0 };
    let width_budget = if vertical {
        270.0
    } else if canvas.width() >= 740.0 {
        WIDE_PAIR_W
    } else {
        SIDE_BY_SIDE_W
    };
    let scale = (canvas.width() / width_budget)
        .min(canvas.height() / height_budget)
        .clamp(0.0, 2.2);
    let zoom = if zoom.is_finite() {
        zoom.clamp(0.6, 1.0)
    } else {
        1.0
    };
    let scale = scale * zoom;
    let width = if !vertical && canvas.width() >= 740.0 {
        252.0
    } else {
        220.0
    };
    let size = Vec2::new(width, 220.0) * scale;
    let delta = if vertical {
        Vec2::new(0.0, (size.y + 20.0 * scale) / 2.0)
    } else {
        Vec2::new((size.x + 4.0 * scale) / 2.0, 0.0)
    };
    let delta = if paired && matches!(edge, "left" | "top") {
        -delta
    } else {
        delta
    };
    (
        egui::Rect::from_center_size(canvas.center() - delta, size),
        egui::Rect::from_center_size(canvas.center() + delta, size),
    )
}

/// Preview the same edge the drop handler would accept. A narrow canvas can use the
/// compact layout for that edge if the dragged screen would otherwise be clipped.
fn snap_preview(
    center: egui::Pos2,
    area: egui::Rect,
    canvas: egui::Rect,
    local: egui::Rect,
    peer: egui::Rect,
    zoom: f32,
) -> Option<(egui::Rect, egui::Rect)> {
    if !canvas.contains(center) || center.distance(peer.center()) <= REBOUND_MIN_PX {
        return None;
    }
    let edge = desktop_ui::dropped_edge(center, local)?;
    let (compact_local, compact_peer) = workspace_rects(area, edge, true, zoom);
    if compact_peer.width() <= f32::EPSILON {
        return None;
    }
    let step = compact_peer.center() - compact_local.center();
    let rest = local.center() + step * (peer.width() / compact_peer.width());
    let bounds = canvas.shrink(4.0);
    if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return None;
    }
    let reach = egui::pos2(
        rest.x.clamp(bounds.left(), bounds.right()),
        rest.y.clamp(bounds.top(), bounds.bottom()),
    );
    if center.distance(reach) > SNAP_RADIUS {
        return None;
    }
    let placed = egui::Rect::from_center_size(rest, peer.size());
    if canvas.contains_rect(placed) {
        Some((local, placed))
    } else if canvas.contains_rect(compact_local) && canvas.contains_rect(compact_peer) {
        Some((compact_local, compact_peer))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_preview_aligns_four_edges_without_escaping_the_canvas() {
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(620.0, 280.0));
        let area = canvas.shrink(20.0);
        let (local, peer) = workspace_rects(area, "right", true, 1.0);
        for (pointer, direction) in [
            (
                egui::pos2(16.0, local.center().y + 5.0),
                egui::vec2(-1.0, 0.0),
            ),
            (peer.center() + egui::vec2(10.0, 8.0), egui::vec2(1.0, 0.0)),
            (
                egui::pos2(local.center().x + 5.0, 10.0),
                egui::vec2(0.0, -1.0),
            ),
            (
                egui::pos2(local.center().x + 5.0, 270.0),
                egui::vec2(0.0, 1.0),
            ),
        ] {
            let (first, second) =
                snap_preview(pointer, area, canvas, local, peer, 1.0).expect("snap preview");
            assert!(canvas.contains_rect(first) && canvas.contains_rect(second));
            assert!(!first.intersects(second));
            let offset = second.center() - first.center();
            assert!((offset.normalized() - direction).length() < 0.01);
        }
        for pointer in [
            peer.center(),
            local.center(),
            peer.center() + egui::vec2(0.0, 50.0),
        ] {
            assert!(snap_preview(pointer, area, canvas, local, peer, 1.0).is_none());
        }
    }

    #[test]
    fn essential_context_and_connection_details_fit_the_supported_first_viewport() -> Result<()> {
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
        app.sidebar_open = true;
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        for paired in [false, true] {
            app.config.fingerprint = paired.then(|| "view-only-not-authentication".into());
            let short = app.workspace_view().short;
            for size in [
                Vec2::new(920.0, 700.0),
                Vec2::new(1180.0, 820.0),
                Vec2::new(1280.0, 800.0),
            ] {
                // Read the details control by ID inside the pass.
                let mut details = None;
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |root| {
                        app.desktop(root);
                        details = root.ctx().read_response(context_control_id("details"));
                    },
                );
                let controls: Vec<_> = [
                    "设备详情",
                    "文件与剪贴板",
                    "两台主屏的相对方向；另一端需设置相反方向。",
                ]
                .into_iter()
                .map(|label| {
                    let bounds = output
                        .shapes
                        .iter()
                        .find_map(|s| text_rect(&s.shape, label).map(|r| (s.clip_rect, r)));
                    (label, bounds)
                })
                .collect();
                // The topmost occurrence of the short status is the title bar capsule.
                let capsule = output
                    .shapes
                    .iter()
                    .filter_map(|s| text_rect(&s.shape, short))
                    .min_by(|a, b| a.min.y.total_cmp(&b.min.y));
                let stop = output
                    .shapes
                    .iter()
                    .find_map(|s| text_rect(&s.shape, "停止协同"));
                let toolbar = output
                    .shapes
                    .iter()
                    .find_map(|s| text_rect(&s.shape, "100%"));
                for label in [
                    "系统",
                    "登记",
                    "设备",
                    "会话",
                    "连接",
                    "键鼠",
                    "接收控制",
                    "本机权限",
                ] {
                    assert!(
                        !painted(&output, label),
                        "{label} should stay in the closed details drawer at {size:?}"
                    );
                }
                output.drop_without_applying_deltas();
                let capsule = capsule.context("title bar status capsule absent")?;
                let stop = stop.context("stop control absent")?;
                let toolbar = toolbar.context("canvas toolbar absent")?;
                assert!(
                    capsule.min.x >= 0.0 && capsule.max.x < stop.min.x,
                    "status capsule collides with the safety controls at {size:?}"
                );
                assert!(
                    capsule.max.y <= 52.0,
                    "status capsule left the bounded title bar row at {size:?}"
                );
                assert!(
                    (52.0..=120.0).contains(&toolbar.min.y),
                    "workspace canvas was pushed below the shared title bar"
                );
                for (label, bounds) in controls {
                    let (clip, rect) = bounds
                        .with_context(|| format!("{label} absent at {size:?}, paired={paired}"))?;
                    assert!(clip.contains_rect(rect), "{label} clipped at {size:?}");
                    assert!(
                        egui::Rect::from_min_size(egui::Pos2::ZERO, size).contains_rect(rect),
                        "{label} left the first viewport at {size:?}"
                    );
                }
                let details = details.context("details switch absent")?;
                let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                assert!(
                    details.interact_rect == details.rect,
                    "details switch clipped at {size:?}"
                );
                assert!(
                    viewport.contains_rect(details.rect),
                    "details switch left the first viewport at {size:?}"
                );
                assert!(
                    details.rect.center().y - toolbar.center().y >= size.y * 0.65,
                    "the canvas and its direction controls should dominate the first viewport"
                );
                assert!(app.child.is_none() && !app.config.native && !app.config.allow);
            }
        }
        drop(app);
        fixture.close()?;
        Ok(())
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
    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1180.0, 820.0),
                )),
                events,
                ..Default::default()
            },
            |root| app.desktop(root),
        )
    }
    fn click(app: &mut App, ctx: &egui::Context, at: egui::Pos2) {
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
    }
    /// One frame whose canvas control `key` is read inside the pass. egui swaps its widget
    /// tables when a pass ends, so `read_response` after a frame returns the frame before it.
    fn frame_with_control(
        app: &mut App,
        ctx: &egui::Context,
        input: egui::RawInput,
        key: &str,
    ) -> (egui::FullOutput, Result<egui::Response>) {
        frame_with_id(app, ctx, input, canvas_control_id(key))
    }
    /// One frame whose control `id` is read inside the pass, as in `frame_with_control`.
    fn frame_with_id(
        app: &mut App,
        ctx: &egui::Context,
        input: egui::RawInput,
        id: egui::Id,
    ) -> (egui::FullOutput, Result<egui::Response>) {
        let mut response = None;
        let output = ctx.run_ui(input, |root| {
            app.desktop(root);
            response = root.ctx().read_response(id);
        });
        (output, response.context("control absent"))
    }
    /// Every painted shape, nested lists flattened.
    fn flat_shapes(output: &egui::FullOutput) -> Vec<&egui::epaint::Shape> {
        fn push<'a>(shape: &'a egui::epaint::Shape, into: &mut Vec<&'a egui::epaint::Shape>) {
            match shape {
                egui::epaint::Shape::Vec(shapes) => {
                    for nested in shapes {
                        push(nested, into);
                    }
                }
                other => into.push(other),
            }
        }
        let mut shapes = Vec::new();
        for clipped in &output.shapes {
            push(&clipped.shape, &mut shapes);
        }
        shapes
    }
    fn painted_count(output: &egui::FullOutput, label: &str) -> usize {
        output
            .shapes
            .iter()
            .filter(|s| text_center(&s.shape, label).is_some())
            .count()
    }
    /// The 1180x820 window of `frame`.
    fn wide_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1180.0, 820.0),
            )),
            ..Default::default()
        }
    }
    fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn key_press(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn painted(output: &egui::FullOutput, label: &str) -> bool {
        output
            .shapes
            .iter()
            .any(|s| text_center(&s.shape, label).is_some())
    }
    /// A focused 920x700 window at an explicit time, because the motion budget is in time.
    fn timed_input(time: f64, events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            time: Some(time),
            events,
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(920.0, 700.0),
            )),
            ..Default::default()
        }
    }
    fn timed_frame(
        app: &mut App,
        ctx: &egui::Context,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(timed_input(time, events), |root| app.desktop(root))
    }
    fn step(app: &mut App, ctx: &egui::Context, time: f64, events: Vec<egui::Event>) {
        let output = timed_frame(app, ctx, time, events);
        output.drop_without_applying_deltas();
    }
    /// Center of the first painted `label`; at 920 points the sidebar hides names, so the
    /// first occurrence is the canvas screen.
    fn label_at(app: &mut App, ctx: &egui::Context, time: f64, label: &str) -> Result<egui::Pos2> {
        let output = timed_frame(app, ctx, time, vec![]);
        let at = output
            .shapes
            .iter()
            .find_map(|paint| text_center(&paint.shape, label));
        output.drop_without_applying_deltas();
        at.context("canvas screen label absent")
    }
    #[test]
    fn arrow_buttons_set_direction_by_pointer_and_keyboard() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.sidebar_open = true;
        app.config.fingerprint = Some("layout-presentation-only".into());
        app.save_config()?;
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        let input = timed_input(0.0, vec![]);
        let (output, left) = frame_with_control(&mut app, &ctx, input, "left");
        output.drop_without_applying_deltas();
        let left = left?;
        assert!(left.enabled());
        let at = left.rect.center();
        step(
            &mut app,
            &ctx,
            0.1,
            vec![egui::Event::PointerMoved(at), pointer(at, true)],
        );
        step(&mut app, &ctx, 0.2, vec![pointer(at, false)]);
        assert_eq!(app.config.edge, "left");
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(app.dir.join("settings.json"))?)?;
        assert_eq!(stored["data"]["edge"], "left");
        // Keyboard: the arrow takes focus by its fixed id and Enter activates it.
        ctx.memory_mut(|memory| memory.request_focus(canvas_control_id("right")));
        let focused = timed_frame(&mut app, &ctx, 0.3, vec![]);
        let mut events = focused.platform_output.events.clone();
        focused.drop_without_applying_deltas();
        let pressed = timed_frame(&mut app, &ctx, 0.4, vec![key_press(egui::Key::Enter)]);
        events.extend(pressed.platform_output.events.clone());
        pressed.drop_without_applying_deltas();
        assert_eq!(app.config.edge, "right");
        let name = Some("另一台在本机右侧");
        let named = events
            .iter()
            .any(|event| event.widget_info().label.as_deref() == name);
        assert!(named, "the right arrow lacks its accessible name");
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn locked_layout_dims_screens_shows_lock_and_disables_arrows() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.sidebar_open = true;
        app.config.fingerprint = Some("layout-presentation-only".into());
        app.save_config()?;
        let path = app.dir.join("settings.json");
        let original = std::fs::read(&path)?;
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        let mut at = egui::Pos2::ZERO;
        for (time, locked) in [(0.0, false), (1.0, true)] {
            app.recovery_blocked = locked;
            let input = timed_input(time, vec![]);
            let (output, left) = frame_with_control(&mut app, &ctx, input, "left");
            let lock = painted(&output, "已锁定");
            let note = painted(&output, LOCKED_NOTE);
            output.drop_without_applying_deltas();
            assert_eq!(lock, locked, "lock chip");
            assert_eq!(note, locked, "locked note");
            let left = left?;
            assert_eq!(left.enabled(), !locked, "arrow enabled state");
            at = left.rect.center();
        }
        // A locked arrow ignores the press; memory and disk keep the old direction.
        step(
            &mut app,
            &ctx,
            1.1,
            vec![egui::Event::PointerMoved(at), pointer(at, true)],
        );
        step(&mut app, &ctx, 1.2, vec![pointer(at, false)]);
        assert_eq!(app.config.edge, "right");
        assert_eq!(std::fs::read(&path)?, original);
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn released_drag_rebounds_once_then_requests_no_repaint() -> Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        const FRAME_SECS: f64 = 1.0 / 60.0;
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.config.fingerprint = Some("layout-presentation-only".into());
        app.config.peer_name = "B".into();
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        let mut time = 0.0;
        for _ in 0..20 {
            step(&mut app, &ctx, time, vec![]);
            time += FRAME_SECS;
        }
        let start = label_at(&mut app, &ctx, time, "B")?;
        let local = label_at(&mut app, &ctx, time, desktop_ui::local_device_name())?;
        let end = egui::pos2(local.x - (start.x - local.x) * 0.65, start.y);
        time += FRAME_SECS;
        let press = vec![egui::Event::PointerMoved(start), pointer(start, true)];
        step(&mut app, &ctx, time, press);
        time += FRAME_SECS;
        step(&mut app, &ctx, time, vec![egui::Event::PointerMoved(end)]);
        assert!(
            app.screen_drag.is_some(),
            "drag did not acquire the peer screen"
        );
        assert_eq!(app.config.edge, "right", "preview committed before release");
        assert!(!app.dir.join("settings.json").exists());
        let requests = std::sync::Arc::new(AtomicUsize::new(0));
        let observed = std::sync::Arc::clone(&requests);
        ctx.set_request_repaint_callback(move |request| {
            if request.delay < std::time::Duration::from_secs(1) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        });
        time += FRAME_SECS;
        step(&mut app, &ctx, time, vec![pointer(end, false)]);
        assert!(app.screen_drag.is_none() && app.config.edge == "left");
        // The pointer leaves, so no hover or tooltip asks for frames of its own.
        time += FRAME_SECS;
        step(&mut app, &ctx, time, vec![egui::Event::PointerGone]);
        time += FRAME_SECS;
        let early = label_at(&mut app, &ctx, time, "B")?;
        assert!(
            requests.load(Ordering::SeqCst) > 0,
            "rebound never asked for a frame"
        );
        for _ in 0..30 {
            time += FRAME_SECS;
            step(&mut app, &ctx, time, vec![]);
        }
        let settled = requests.load(Ordering::SeqCst);
        time += FRAME_SECS;
        let rested = label_at(&mut app, &ctx, time, "B")?;
        for _ in 0..120 {
            time += FRAME_SECS;
            step(&mut app, &ctx, time, vec![]);
        }
        assert_eq!(
            requests.load(Ordering::SeqCst),
            settled,
            "motion kept repainting"
        );
        // Released left of its new place, the screen glides right instead of jumping.
        assert!(rested.x - early.x > 10.0, "{early:?} -> {rested:?}");
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(app.dir.join("settings.json"))?)?;
        assert_eq!(stored["data"]["edge"], "left");
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn canvas_devices_change_selection_without_writing_trust_layout_or_grants() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.config.fingerprint = Some("device-card-presentation-only".into());
        app.config.peer_name = "已登记电脑".into();
        let original = app.config.clone();
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        for (label, selected) in [
            ("已登记电脑".to_owned(), true),
            (desktop_ui::local_device_name().to_owned(), false),
        ] {
            let output = frame(&mut app, &ctx, vec![]);
            // The lowest device name belongs to the canvas, below its illustration.
            let at = output
                .shapes
                .iter()
                .filter_map(|s| text_center(&s.shape, &label))
                .max_by(|a, b| a.y.total_cmp(&b.y));
            output.drop_without_applying_deltas();
            let at = at.context("canvas device absent")?;
            click(&mut app, &ctx, at);
            assert_eq!(app.workspace_peer_selected, selected);
            assert!(app.config == original && app.child.is_none());
            assert!(!app.worker_permissions.needs_poll() && !app.native_confirmation);
        }
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn readonly_status_and_detail_remain_visible_without_a_primary_action() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        drop(app.config_store.take());
        let view = app.workspace_view();
        assert_eq!(view.action, desktop_state::Action::None);
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        let output = frame(&mut app, &ctx, vec![]);
        let title_visible = output
            .shapes
            .iter()
            .any(|s| text_center(&s.shape, view.title).is_some());
        let detail_visible = output
            .shapes
            .iter()
            .any(|s| text_center(&s.shape, view.detail).is_some());
        output.drop_without_applying_deltas();
        assert!(title_visible && detail_visible);
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn opened_device_details_pairs_each_status_icon_with_its_label_and_value() -> Result<()> {
        use egui::epaint::Shape;
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let original = app.config.clone();
        let ctx = crate::tests::ui_context();
        app.connection_details_open = true;
        app.theme(&ctx);
        let rows = [
            ("connection", "连接"),
            ("input", "键鼠"),
            ("receive", "接收控制"),
            ("permissions", "本机权限"),
        ];
        for paired in [false, true] {
            app.config.fingerprint = paired.then(|| "context-rows-presentation-only".into());
            // The floating area and its scroll clip need a layout pass before inspection.
            for _ in 0..2 {
                frame(&mut app, &ctx, vec![]).drop_without_applying_deltas();
            }
            let mut found = Vec::new();
            let output = ctx.run_ui(wide_input(), |root| {
                app.desktop(root);
                for (key, _) in rows {
                    found.push(root.ctx().read_response(context_control_id(key)));
                }
            });
            let shapes = flat_shapes(&output);
            for ((key, label), response) in rows.into_iter().zip(found) {
                let row = response.with_context(|| format!("{key} row absent"))?;
                let area = row.rect.expand(2.0);
                let mut label_rect = None;
                let mut words = 0;
                let mut glyphs = Vec::new();
                for shape in &shapes {
                    let rect = shape.visual_bounding_rect();
                    if !area.contains_rect(rect) {
                        continue;
                    }
                    match *shape {
                        Shape::Text(text) if text.galley.job.text == label => {
                            label_rect = Some(rect);
                        }
                        Shape::Text(text) if !text.galley.job.text.is_empty() => {
                            words += 1;
                        }
                        Shape::Text(_) => (),
                        _ => glyphs.push(rect),
                    }
                }
                let label_rect = label_rect.with_context(|| format!("{label} text absent"))?;
                assert!(words >= 1, "{label} row lacks its short word");
                let (left, right) = (label_rect.min.x + 0.5, label_rect.max.x);
                let icon = glyphs.iter().any(|rect| rect.max.x <= left);
                assert!(icon, "{label} row lacks an icon before its label");
                // The value shape after the label keeps color from being the only cue.
                let shape = glyphs.iter().any(|rect| rect.min.x >= right);
                assert!(shape, "{label} row lacks a value shape");
            }
            output.drop_without_applying_deltas();
            assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        }
        app.config.fingerprint = original.fingerprint.clone();
        assert!(app.config == original);
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn details_drawer_plays_one_transition_each_way_then_requests_no_repaint() -> Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        const FRAME_SECS: f64 = 1.0 / 60.0;
        const HEADING: &str = "连接与身份详情";
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let original = app.config.clone();
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        let mut time = 0.0;
        for _ in 0..20 {
            step(&mut app, &ctx, time, vec![]);
            time += FRAME_SECS;
        }
        let requests = std::sync::Arc::new(AtomicUsize::new(0));
        let observed = std::sync::Arc::clone(&requests);
        ctx.set_request_repaint_callback(move |request| {
            if request.delay < std::time::Duration::from_secs(1) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        });
        for open in [true, false] {
            let input = timed_input(time, vec![]);
            let id = context_control_id("details");
            let (output, switch) = frame_with_id(&mut app, &ctx, input, id);
            output.drop_without_applying_deltas();
            let at = switch?.rect.center();
            let before = requests.load(Ordering::SeqCst);
            time += FRAME_SECS;
            let press = vec![egui::Event::PointerMoved(at), pointer(at, true)];
            step(&mut app, &ctx, time, press);
            time += FRAME_SECS;
            step(&mut app, &ctx, time, vec![pointer(at, false)]);
            assert_eq!(app.connection_details_open, open);
            // The pointer leaves, so no hover or tooltip asks for frames of its own.
            time += FRAME_SECS;
            step(&mut app, &ctx, time, vec![egui::Event::PointerGone]);
            time += FRAME_SECS;
            let early = timed_frame(&mut app, &ctx, time, vec![]);
            let shown_early = painted(&early, HEADING);
            early.drop_without_applying_deltas();
            // Opening, the drawer is already arriving; closing, it is still leaving.
            assert!(shown_early, "drawer missing mid-transition, open={open}");
            assert!(
                requests.load(Ordering::SeqCst) > before,
                "drawer transition never asked for a frame"
            );
            // EXPAND_SECS is 160 ms, inside the 360 ms interaction budget.
            for _ in 0..30 {
                time += FRAME_SECS;
                step(&mut app, &ctx, time, vec![]);
            }
            let settled = requests.load(Ordering::SeqCst);
            time += FRAME_SECS;
            let rested = timed_frame(&mut app, &ctx, time, vec![]);
            let shown = painted(&rested, HEADING);
            let metadata = painted(&rested, "系统");
            rested.drop_without_applying_deltas();
            assert_eq!(shown, open, "drawer end state");
            assert_eq!(metadata, open, "device metadata belongs inside the drawer");
            for _ in 0..120 {
                time += FRAME_SECS;
                step(&mut app, &ctx, time, vec![]);
            }
            assert_eq!(
                requests.load(Ordering::SeqCst),
                settled,
                "drawer kept repainting, open={open}"
            );
        }
        assert!(app.config == original && app.child.is_none() && !app.pairing_open);
        assert!(!app.worker_permissions.needs_poll() && !app.native_confirmation);
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn workspace_bar_paints_one_primary_button_and_keeps_its_gate() -> Result<()> {
        use crate::desktop_state::Action;
        let labels = [
            Action::AddDevice,
            Action::StartInput,
            Action::CheckPermissions,
            Action::Connect,
            Action::Recovery,
            Action::None,
        ]
        .map(Action::label);
        let fixture = crate::tests::Fixture::new()?;
        let ctx = crate::tests::ui_context();
        // Unregistered, recovery, registered idle and read only, each in a fresh window.
        for state in 0..4 {
            let mut app = App::load(fixture.path.clone());
            app.theme(&ctx);
            if state > 0 {
                app.config.fingerprint = Some("primary-presentation-only".into());
            }
            app.recovery_blocked = state == 1;
            if state == 3 {
                drop(app.config_store.take());
            }
            let action = app.workspace_view().action;
            let output = frame(&mut app, &ctx, vec![]);
            let counts = labels.map(|label| painted_count(&output, label));
            let at = output
                .shapes
                .iter()
                .find_map(|s| text_center(&s.shape, action.label()));
            output.drop_without_applying_deltas();
            for (label, count) in labels.into_iter().zip(counts) {
                let expected = usize::from(action != Action::None && label == action.label());
                assert_eq!(count, expected, "{label} in state {state}");
            }
            match action {
                Action::AddDevice => {
                    click(&mut app, &ctx, at.context("add button absent")?);
                    assert!(app.pairing_open && app.child.is_none());
                }
                Action::Recovery => {
                    click(&mut app, &ctx, at.context("recovery button absent")?);
                    assert!(app.dialog == Some(Dialog::Recovery));
                }
                _ => assert!(state >= 2, "state {state} offered {action:?}"),
            }
            assert_eq!(action == Action::None, state == 3);
            assert!(app.child.is_none() && !app.config.native && !app.config.allow);
            assert!(!app.worker_permissions.needs_poll() && !app.native_confirmation);
            drop(app);
        }
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn recovery_and_pending_receipts_lock_layout_after_the_worker_exits() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.config.fingerprint = Some("layout-presentation-only".into());
        app.save_config()?;
        let original = std::fs::read(app.dir.join("settings.json"))?;
        assert!(app.child.is_none() && app.layout_editable());
        app.recovery_blocked = true;
        assert!(!app.layout_editable() && !app.try_set_edge("left"));
        assert_eq!(app.config.edge, "right");
        app.recovery_blocked = false;
        // Receipt bookkeeping only; these test values never authenticate a peer.
        app.config.pairing_receipt = Some(pairing_receipt::Record::pending(
            [7; 32],
            &"a".repeat(64),
            &"b".repeat(64),
        )?);
        assert!(app.pairing_pending());
        assert!(!app.layout_editable() && !app.try_set_edge("left"));
        assert_eq!(app.config.edge, "right");
        assert_eq!(std::fs::read(app.dir.join("settings.json"))?, original);
        assert!(app.child.is_none());
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn direction_click_rolls_back_memory_when_the_real_store_digest_conflicts() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.sidebar_open = true;
        app.config.fingerprint = Some("layout-presentation-only".into());
        app.save_config()?;
        let path = app.dir.join("settings.json");
        let mut external = std::fs::read(&path)?;
        external.push(b'\n');
        std::fs::write(&path, &external)?;
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        // The former layout tab, still chosen after pairing, opens the same canvas.
        for legacy in [false, true] {
            app.device_tab = if legacy {
                DeviceTab::Layout
            } else {
                DeviceTab::Device
            };
            let output = frame(&mut app, &ctx, vec![]);
            let at = output
                .shapes
                .iter()
                .find_map(|s| text_center(&s.shape, "左侧"))
                .context("direction control absent")?;
            output.drop_without_applying_deltas();
            click(&mut app, &ctx, at);
            assert_eq!(app.config.edge, "right");
            assert!(app.notice.contains("其他进程已修改配置"));
            assert_eq!(std::fs::read(&path)?, external);
        }
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn ordinary_geometry_report_is_opt_in_bounded_and_never_overwrites() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let path = fixture.path.join("widget-geometry.json");
        let mut app = App::load(fixture.path.clone());
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        frame(&mut app, &ctx, vec![]).drop_without_applying_deltas();
        assert!(!path.exists() && app.layout_geometry.is_empty());
        app.layout_report = Some(path.clone());
        frame(&mut app, &ctx, vec![]).drop_without_applying_deltas();
        let bytes = std::fs::read(&path)
            .with_context(|| format!("visible controls: {:?}", app.layout_geometry.keys()))?;
        let report: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(report["version"], 2);
        assert_eq!(report["scope"], "isolated_gui_widget_geometry");
        for key in [
            "nav_sidebar",
            "nav_layout",
            "nav_sharing",
            "nav_gestures",
            "nav_shortcuts",
            "nav_settings",
            "add_device",
            "local_screen",
            "primary_action",
        ] {
            let rect = report["controls"][key]
                .as_array()
                .context("missing rendered control")?;
            assert_eq!(rect.len(), 4);
            let values: Vec<f64> = rect.iter().map(|v| v.as_f64().unwrap()).collect();
            assert!(values.iter().all(|v| v.is_finite() && *v >= 0.0));
            assert!(values[2] > 0.0 && values[3] > 0.0);
            assert!(values[0] + values[2] <= 1180.0 && values[1] + values[3] <= 820.0);
        }
        app.layout_report = Some(path.clone());
        frame(&mut app, &ctx, vec![]).drop_without_applying_deltas();
        assert_eq!(std::fs::read(&path)?, bytes);
        assert!(app.notice.contains("UI几何报告未写入"));
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn navigation_reaches_every_entry_and_keeps_real_safety_controls_without_side_effects(
    ) -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        // Exercise the labelled, expanded rail; compact controls retain these accessible names.
        app.sidebar_open = true;
        // Sidebar entries, subpage back arrows and in-page links, in the order a person
        // could click them; together they reach every page of the shell.
        for (page, label) in [
            (Page::Settings, "设置"),
            (Page::Displays, "返回"),
            (Page::Shortcuts, "快捷键"),
            (Page::Home, "查看协作总览"),
            (Page::Shortcuts, "返回"),
            (Page::GestureLab, "手势实验室"),
            (Page::Shortcuts, "返回"),
            (Page::GestureRules, "规则与应用"),
            (Page::Shortcuts, "返回"),
            (Page::Displays, "返回"),
            (Page::Transfers, "文件与剪贴板"),
            (Page::Clipboard, "剪贴板"),
            (Page::Audio, "音频"),
            (Page::Transfers, "文件传输"),
            (Page::Displays, "返回"),
            (Page::Settings, "设置"),
            (Page::Displays, desktop_ui::local_device_name()),
        ] {
            let output = frame(&mut app, &ctx, vec![]);
            let at = output
                .shapes
                .iter()
                .find_map(|s| text_center(&s.shape, label));
            let safety_controls: Vec<_> = ["停止协同", "紧急恢复本机"]
                .into_iter()
                .map(|safety_label| {
                    output
                        .shapes
                        .iter()
                        .find_map(|s| text_center(&s.shape, safety_label))
                })
                .collect();
            output.drop_without_applying_deltas();
            let at = at.with_context(|| format!("navigation entry absent: {label}"))?;
            for control in safety_controls {
                let center = control.context("fixed safety control absent")?;
                assert!(
                    center.y <= 52.0,
                    "safety toolbar grew beyond its bounded row"
                );
            }
            app.native_confirmation = true;
            click(&mut app, &ctx, at);
            assert!(app.page == page && !app.native_confirmation && app.screen_drag.is_none());
            assert!(app.child.is_none() && !app.worker_permissions.needs_poll());
            assert!(!app.data_job_active());
            assert!(!app.config.native && !app.config.allow && !app.pairing_open);
        }
        app.native_confirmation = true;
        app.dialog = Some(Dialog::NativeStart);
        app.screen_drag = Some((Vec2::ZERO, egui::Pos2::ZERO, egui::Rect::EVERYTHING));
        app.navigate_to(Page::Displays);
        assert!(!app.native_confirmation && app.dialog.is_none() && app.screen_drag.is_none());
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn view_zoom_changes_geometry_without_touching_direction_or_grants() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.sidebar_open = true;
        let original = app.config.clone();
        let ctx = crate::tests::ui_context();
        app.theme(&ctx);
        // The zoom buttons are icons now; their fixed ids carry the former text's role.
        let (output, zoom_out) = frame_with_control(&mut app, &ctx, wide_input(), "zoom-out");
        output.drop_without_applying_deltas();
        click(&mut app, &ctx, zoom_out?.rect.center());
        assert!(app.workspace_zoom < 1.0 && app.workspace_zoom >= 0.6);
        assert!(app.config == original && app.child.is_none() && app.screen_drag.is_none());
        let (output, fit) = frame_with_control(&mut app, &ctx, wide_input(), "zoom-fit");
        output.drop_without_applying_deltas();
        click(&mut app, &ctx, fit?.rect.center());
        assert_eq!(app.workspace_zoom, 1.0);
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn empty_canvas_add_opens_real_pairing_without_clickthrough_or_identity_creation() -> Result<()>
    {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let ctx = crate::tests::ui_context();
        let output = frame(&mut app, &ctx, vec![]);
        let at = output
            .shapes
            .iter()
            .find_map(|s| text_center(&s.shape, "添加另一台电脑"))
            .context("canvas add button absent")?;
        output.drop_without_applying_deltas();
        click(&mut app, &ctx, at);
        assert!(app.pairing_open && app.child.is_none() && !app.native_confirmation);
        assert!(!app.config.native && !app.config.allow);
        assert!(
            !fixture.path.join("identity").exists() && !fixture.path.join("settings.json").exists()
        );
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn selecting_roster_peer_changes_only_context_not_layout_trust_or_permissions() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.config.fingerprint = Some("presentation-only-not-authentication".into());
        let original = app.config.clone();
        app.page = Page::Devices;
        app.sidebar_open = true;
        let ctx = crate::tests::ui_context();
        let output = frame(&mut app, &ctx, vec![]);
        // The roster lives in the expanded rail: the peer name painted inside its column.
        let label = app.config.peer_name.clone();
        let at = output
            .shapes
            .iter()
            .filter_map(|s| text_center(&s.shape, &label))
            .find(|at| at.x < desktop_style::tokens::SIDEBAR_EXPANDED_W)
            .context("roster peer absent")?;
        output.drop_without_applying_deltas();
        click(&mut app, &ctx, at);
        assert!(app.workspace_peer_selected && app.child.is_none());
        assert!(app.config == original && !fixture.path.join("settings.json").exists());
        drop(app);
        fixture.close()?;
        Ok(())
    }
    #[test]
    fn compact_vertical_layout_leaves_reachable_targets_on_both_sides() {
        let canvas = egui::Rect::from_min_size(egui::pos2(30.0, 50.0), Vec2::new(270.0, 180.0));
        for (edge, target, from_top) in [("bottom", "top", true), ("top", "bottom", false)] {
            let (local, peer) = workspace_rects(canvas.shrink(20.0), edge, true, 1.0);
            let height = if from_top {
                local.top() - canvas.top()
            } else {
                canvas.bottom() - local.bottom()
            };
            assert!(height - 10.0 >= 32.0);
            let y = if from_top {
                canvas.top() + 16.0
            } else {
                canvas.bottom() - 16.0
            };
            let end = egui::pos2(local.center().x, y);
            let events = [
                pointer(peer.center(), true),
                egui::Event::PointerMoved(end),
                pointer(end, false),
            ];
            let mut draft = None;
            assert_eq!(
                desktop_ui::update_layout_drag(
                    &mut draft, &events, peer, local, canvas, true, false,
                ),
                Some(target)
            );
            assert!(draft.is_none());
        }
    }

    #[test]
    fn primary_screen_and_peer_stay_inside_compact_canvas_in_all_directions() {
        for size in [
            Vec2::new(270.0, 180.0),
            Vec2::new(270.0, 220.0),
            Vec2::new(620.0, 285.0),
            Vec2::new(1000.0, 400.0),
        ] {
            let canvas = egui::Rect::from_min_size(egui::pos2(30.0, 50.0), size);
            for edge in ["left", "right", "top", "bottom"] {
                for zoom in [0.0, 0.6, 0.8, 1.0, 2.0, f32::NAN] {
                    let (local, peer) = workspace_rects(canvas, edge, true, zoom);
                    assert!(canvas.contains_rect(local) && canvas.contains_rect(peer));
                    assert!(!local.intersects(peer));
                    let mut draft = None;
                    let start = peer.center();
                    let end = canvas.center() - (peer.center() - canvas.center());
                    let events = [
                        egui::Event::PointerButton {
                            pos: start,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                        egui::Event::PointerMoved(end),
                        egui::Event::PointerButton {
                            pos: end,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ];
                    // An acquired drag that becomes locked can never save a direction.
                    desktop_ui::update_layout_drag(
                        &mut draft,
                        &events[..1],
                        peer,
                        local,
                        canvas,
                        true,
                        true,
                    );
                    assert!(draft.is_some());
                    assert_eq!(
                        desktop_ui::update_layout_drag(
                            &mut draft,
                            &events[1..],
                            peer,
                            local,
                            canvas,
                            false,
                            false,
                        ),
                        None
                    );
                    assert!(draft.is_none());
                }
            }
        }
    }
    #[test]
    fn default_workspace_and_selection_render_without_identity_network_or_grants() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        assert!(app.page == Page::Displays && !app.workspace_peer_selected);
        let ctx = crate::tests::ui_context();
        for paired in [false, true] {
            app.config.fingerprint = paired.then(|| "presentation-only-not-authentication".into());
            for selected in [false, true] {
                app.workspace_peer_selected = selected;
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(920.0, 700.0),
                        )),
                        ..Default::default()
                    },
                    |root| app.desktop(root),
                );
                assert!(!output.shapes.is_empty());
                assert!(painted(&output, "紧急恢复本机"));
                assert!(!painted(&output, "100%"));
                assert!(!painted(&output, "左侧"));
                assert!(!painted(&output, "文件与剪贴板"));
                assert!(painted(&output, if paired { "未连接" } else { "尚未连接" }));
                if paired {
                    assert!(painted(&output, &app.config.peer_name));
                    assert!(painted(&output, desktop_ui::local_device_name()));
                }
                output.drop_without_applying_deltas();
                assert!(app.child.is_none() && !app.config.native && !app.config.allow);
                assert!(
                    !fixture.path.join("settings.json").exists()
                        && !fixture.path.join("identity").exists()
                );
            }
        }
        drop(app);
        fixture.close()?;
        Ok(())
    }

    #[test]
    fn keyboard_arrows_and_undo_redo_follow_layout_locks() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        app.config.fingerprint = Some("presentation-only-not-authentication".into());
        app.config.edge = "right".into();
        let ctx = crate::tests::ui_context();
        let press = |app: &mut App, key: egui::Key, modifiers: egui::Modifiers| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 800.0),
                )),
                events: vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                    egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: false,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            };
            ctx.run_ui(input, |root| app.desktop(root))
                .drop_without_applying_deltas();
        };
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        press(&mut app, egui::Key::ArrowLeft, egui::Modifiers::NONE);
        assert_eq!(app.config.edge, "left");
        press(&mut app, egui::Key::ArrowUp, egui::Modifiers::NONE);
        assert_eq!(app.config.edge, "top");
        press(&mut app, egui::Key::Z, ctrl);
        assert_eq!(app.config.edge, "left");
        press(&mut app, egui::Key::Z, ctrl);
        assert_eq!(app.config.edge, "right");
        press(&mut app, egui::Key::Y, ctrl);
        assert_eq!(app.config.edge, "left");

        // Recovery lock blocks both arrow arrangement and undo/redo.
        app.recovery_blocked = true;
        press(&mut app, egui::Key::ArrowDown, egui::Modifiers::NONE);
        assert_eq!(app.config.edge, "left");
        assert!(!app.undo_edge());
        assert!(!app.redo_edge());
        app.recovery_blocked = false;

        // Open details drawer blocks canvas arrows so text fields stay safe.
        app.connection_details_open = true;
        press(&mut app, egui::Key::ArrowDown, egui::Modifiers::NONE);
        assert_eq!(app.config.edge, "left");
        press(&mut app, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!app.connection_details_open);
        drop(app);
        fixture.close()?;
        Ok(())
    }

    #[test]
    fn context_menu_opens_on_right_click_and_closes_on_escape_without_grants() -> Result<()> {
        let fixture = crate::tests::Fixture::new()?;
        let mut app = App::load(fixture.path.clone());
        let ctx = crate::tests::ui_context();
        app.open_context_menu(ContextMenuTarget::Peer, egui::pos2(240.0, 200.0));
        assert!(app.context_menu.is_none());
        app.open_context_menu(ContextMenuTarget::Local, egui::pos2(240.0, 200.0));
        assert!(app.context_menu.is_some());
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |root| app.desktop(root),
        )
        .drop_without_applying_deltas();
        assert!(app.context_menu.is_some());
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 800.0),
                )),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |root| app.desktop(root),
        )
        .drop_without_applying_deltas();
        assert!(app.context_menu.is_none());
        assert!(app.child.is_none() && !app.config.native && !app.config.allow);
        assert!(!fixture.path.join("identity").exists());
        drop(app);
        fixture.close()?;
        Ok(())
    }
}
