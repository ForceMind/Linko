//! Sharing entry points. Illustrations never read the screen or microphone.
use super::{
    desktop_style::{self, tokens},
    icons::{Direction, Icon},
    visual_assets::{self, DeviceKind},
    App, Page,
};
use eframe::egui::{self, vec2, Color32, Rect, Sense, Stroke};

fn title(ui: &mut egui::Ui, icon: Icon, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
        icon.paint(ui.painter(), rect, ui.visuals().text_color());
        ui.strong(text);
    });
}

fn window_art(ui: &mut egui::Ui) {
    let width = ui.available_width();
    let budget = (ui.ctx().viewport_rect().height() - 592.0).clamp(90.0, 192.0);
    let height = (width * 0.26).min(budget);
    let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let p = ui.painter_at(area);
    let c = area.center();
    let span = width.min(910.0).min(height * 5.5);
    let ink = tokens::accent_color(ui.visuals().dark_mode);
    for i in -6..6 {
        let pos = c + vec2(i as f32 * span * 0.022, 0.0);
        p.line_segment([pos, pos + vec2(span * 0.012, 0.0)], Stroke::new(1.5, ink));
    }
    let arrow = Rect::from_center_size(c + vec2(span * 0.135, 0.0), vec2(16.0, 16.0));
    Icon::Arrow(Direction::Right).paint(&p, arrow, ink);
    for (sign, kind) in [(-1.0, DeviceKind::Desktop), (1.0, DeviceKind::Laptop)] {
        if let Some(art) = visual_assets::device_art(ui.ctx(), kind) {
            let w = (span * 0.32).min(height * 0.92 * art.aspect);
            let center = c + vec2(sign * span * 0.31, 0.0);
            let rect = Rect::from_center_size(center, vec2(w, w / art.aspect));
            p.image(art.texture.id(), rect, art.uv, Color32::WHITE);
        }
    }
    let w = span * 0.18;
    let frame = Rect::from_center_size(c - vec2(0.0, height * 0.08), vec2(w, w * 0.69));
    p.rect_filled(
        frame.translate(vec2(0.0, 4.0)),
        6.0,
        tokens::faded(ink, 0.14),
    );
    p.rect_filled(frame, 6.0, Color32::WHITE);
    if let Some(art) = visual_assets::peer_screen(ui.ctx()) {
        let mut image = frame.shrink(3.0);
        image.min.y += 7.0;
        let inset = art.uv.size();
        let uv = Rect::from_min_max(
            art.uv.min + inset * vec2(0.04, 0.06),
            art.uv.min + inset * vec2(0.96, 0.74),
        );
        p.image(art.texture.id(), image, uv, Color32::WHITE);
    }
    for i in 0..3 {
        p.circle_filled(frame.min + vec2(6.0 + i as f32 * 5.0, 5.0), 1.3, ink);
    }
}

fn secondary_art(ui: &mut egui::Ui, files: bool) {
    let width = ui.available_width();
    let (area, _) = ui.allocate_exact_size(vec2(width, 68.0), Sense::hover());
    let p = ui.painter_at(area);
    let ink = tokens::accent_color(ui.visuals().dark_mode);
    let c = area.center();
    if files {
        let x = (width * 0.29).min(64.0);
        let blue = Color32::from_rgb(73, 152, 249);
        let left = Rect::from_center_size(c - vec2(x, 0.0), vec2(50.0, 34.0));
        let tab = Rect::from_min_size(left.min - vec2(0.0, 7.0), vec2(24.0, 12.0));
        p.rect_filled(tab, 4.0, blue);
        p.rect_filled(left.translate(vec2(0.0, -2.0)), 5.0, blue);
        p.rect_filled(left.shrink(3.0), 3.0, Color32::WHITE);
        let face = left.translate(vec2(0.0, 5.0));
        p.rect_filled(face, 5.0, Color32::from_rgb(111, 181, 255));
        let target = Rect::from_center_size(c + vec2(x, 0.0), vec2(54.0, 54.0));
        Icon::Folder.paint(&p, target, ink);
        let arrow = Rect::from_center_size(c, vec2(22.0, 22.0));
        Icon::Arrow(Direction::Right).paint(&p, arrow, ink);
    } else {
        for i in -14i32..=14 {
            let x = i as f32 * width.min(260.0) / 30.0;
            if x.abs() > 28.0 {
                let h = 3.0 + (i * i % 17) as f32;
                let line = [c + vec2(x, -h), c + vec2(x, h)];
                p.line_segment(line, Stroke::new(3.0, tokens::faded(ink, 0.32)));
            }
        }
        p.circle_filled(c, 24.0, tokens::faded(ink, 0.12));
        let capsule = Rect::from_center_size(c - vec2(0.0, 5.0), vec2(10.0, 18.0));
        p.rect_filled(capsule, 5.0, ink);
        let stroke = Stroke::new(2.0, ink);
        let arc = (0..=16).map(|i| {
            let t = i as f32 * std::f32::consts::PI / 16.0;
            c + vec2(t.cos() * 10.0, t.sin() * 10.0 - 2.0)
        });
        p.add(egui::Shape::line(arc.collect(), stroke));
        p.line_segment([c + vec2(0.0, 8.0), c + vec2(0.0, 14.0)], stroke);
    }
}

impl App {
    pub(super) fn sharing_overview(&mut self, ui: &mut egui::Ui) {
        self.subpage_header(ui, "共享", Page::Displays);
        desktop_style::card(ui)
            .inner_margin(12.0)
            .fill(desktop_style::selection_colors(ui).0)
            .show(ui, |ui| {
                title(ui, Icon::Device, "窗口");
                if !self.window_view.preview(ui) {
                    window_art(ui);
                }
                self.window_controls(ui);
            });
        ui.add_space(4.0);
        if ui.available_width() >= 438.0 {
            ui.columns(2, |columns| {
                self.sharing_card(&mut columns[0], true);
                self.sharing_card(&mut columns[1], false);
            });
        } else {
            self.sharing_card(ui, true);
            ui.add_space(8.0);
            self.sharing_card(ui, false);
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(((ui.available_width() - 244.0) * 0.5).max(0.0));
            for (label, page) in [
                ("文件记录", Page::Transfers),
                ("剪贴板", Page::Clipboard),
                ("音频", Page::Audio),
            ] {
                if ui.button(label).clicked() {
                    self.navigate_to(page);
                }
            }
        });
    }

    fn sharing_card(&mut self, ui: &mut egui::Ui, files: bool) {
        let card = desktop_style::card(ui).inner_margin(12.0);
        card.show(ui, |ui| {
            if files {
                title(ui, Icon::Folder, "文件");
            } else {
                title(ui, Icon::Audio, "麦克风");
            }
            secondary_art(ui, files);
            ui.vertical_centered(|ui| {
                ui.set_min_height(34.0);
                if files {
                    let ready = cfg!(any(all(windows, target_env = "msvc"), target_os = "macos"))
                        && super::data_access::ready(self)
                        && !self.file_panel.is_active()
                        && self.child.is_none();
                    if ui
                        .add_enabled(ready, egui::Button::new("开启一次拖放"))
                        .on_disabled_hover_text("需在 Windows 或 Mac 配对并结束当前协同及传输")
                        .clicked()
                    {
                        self.navigate_to(Page::Transfers);
                        #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                        {
                            let mut files = std::mem::take(&mut self.file_panel);
                            files.begin_from_sharing(self, ui.ctx());
                            self.file_panel = files;
                        }
                    }
                } else {
                    egui::ComboBox::from_id_salt("microphone-destination")
                        .selected_text("本机扬声器")
                        .show_ui(ui, |ui| {
                            if ui.button("本机扬声器").clicked() {
                                #[cfg(any(
                                    all(windows, target_env = "msvc"),
                                    target_os = "macos"
                                ))]
                                self.audio_panel.select_microphone(false);
                                self.navigate_to(Page::Audio);
                            }
                            #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                            if self.audio_panel.microphone_available(ui.ctx()) {
                                if ui.button("屏跃麦克风").clicked() {
                                    self.audio_panel.select_microphone(true);
                                    self.navigate_to(Page::Audio);
                                }
                                return;
                            }
                            ui.add_enabled(false, egui::Button::new("屏跃麦克风 · 未安装"));
                        });
                }
            });
        });
    }
}
