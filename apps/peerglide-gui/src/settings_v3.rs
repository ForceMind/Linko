//! Settings landing page. All preference writes and permission actions use the
//! existing detail views.
use crate::{
    desktop_style::{self, tokens, Tone},
    icons::{Direction, Icon},
    App, Page, SettingsSection,
};
use eframe::egui;

impl App {
    pub(super) fn settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.settings_section != SettingsSection::Overview {
            let title = match self.settings_section {
                SettingsSection::General => "常规",
                SettingsSection::Permissions => "系统权限",
                SettingsSection::Advanced => "诊断与资料",
                SettingsSection::Overview => "",
            };
            ui.horizontal_wrapped(|ui| {
                if crate::shell_ui::icon_button(
                    ui,
                    Icon::Arrow(Direction::Left),
                    "返回设置",
                    true,
                )
                .clicked()
                {
                    self.settings_section = SettingsSection::Overview;
                }
                ui.label(desktop_style::heading_text(title));
            });
            ui.add_space(12.0);
            if self.settings_section != SettingsSection::Overview {
                self.settings_details(ui, ctx);
            }
            return;
        }
        let width = ui.available_width().min(910.0);
        let wide = width >= 620.0;
        let space = (ui.available_width() - width).max(0.0) * 0.5;
        let height = ui.ctx().viewport_rect().height();
        ui.add_space((height * 0.14).clamp(12.0, 100.0));
        ui.horizontal_top(|ui| {
            ui.add_space(space);
            ui.vertical(|ui| {
                ui.set_width(width);
                if wide {
                    ui.horizontal(|ui| {
                        let art_width = width * 0.42;
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(art_width, 270.0),
                            egui::Sense::hover(),
                        );
                        crate::visual_assets::v3_art(ui, rect.shrink(14.0), "gear");
                        ui.vertical(|ui| {
                            ui.set_width(
                                (width - art_width - ui.spacing().item_spacing.x).max(1.0),
                            );
                            self.settings_menu(ui);
                        });
                    });
                } else {
                    ui.vertical_centered(|ui| {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::Vec2::splat(width.min(145.0)),
                            egui::Sense::hover(),
                        );
                        crate::visual_assets::v3_art(ui, rect, "gear");
                    });
                    ui.add_space(10.0);
                    self.settings_menu(ui);
                }
            });
        });
    }

    fn settings_menu(&mut self, ui: &mut egui::Ui) {
        desktop_style::card(ui).inner_margin(12.0).show(ui, |ui| {
            for (index, (icon, label, section)) in [
                (Icon::Sliders, "常规", Some(SettingsSection::General)),
                (Icon::Shield, "系统权限", Some(SettingsSection::Permissions)),
                (Icon::Keyboard, "快捷键", None),
                (Icon::Log, "诊断与资料", Some(SettingsSection::Advanced)),
            ]
            .into_iter()
            .enumerate()
            {
                if index > 0 {
                    ui.separator();
                }
                if settings_row(ui, icon, label).clicked() {
                    if let Some(section) = section {
                        self.settings_section = section;
                    } else {
                        self.navigate_to(Page::Shortcuts);
                    }
                }
            }
            if !self.writable() {
                ui.separator();
                desktop_style::pill(ui, "设置只读，原资料已保留", Tone::Warning);
            }
            if self.application_menu_error.is_some() {
                desktop_style::pill(ui, "退出恢复入口未就绪", Tone::Warning);
            }
        });
    }
}

fn settings_row(ui: &mut egui::Ui, icon: Icon, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), 52.0),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    if ui.is_rect_visible(rect) {
        let dark = ui.visuals().dark_mode;
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let ink = ui.visuals().text_color();
        let left = egui::pos2(rect.left() + 18.0, rect.center().y);
        let right = egui::pos2(rect.right() - 18.0, rect.center().y);
        if response.hovered() || response.has_focus() {
            painter.rect_filled(rect, 10.0, desktop_style::selection_colors(ui).0);
        }
        if response.has_focus() {
            painter.rect_stroke(
                rect.shrink(1.0),
                10.0,
                egui::Stroke::new(1.0, tokens::accent_color(dark)),
                egui::StrokeKind::Inside,
            );
        }
        icon.paint(
            &painter,
            egui::Rect::from_center_size(left, egui::Vec2::splat(20.0)),
            ink,
        );
        painter.text(
            egui::pos2(left.x + 28.0, left.y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::TextStyle::Button.resolve(ui.style()),
            ink,
        );
        let chevron = |x, y| right + egui::vec2(x, y);
        painter.add(egui::Shape::line(
            vec![chevron(-3.0, -5.0), chevron(2.0, 0.0), chevron(-3.0, 5.0)],
            egui::Stroke::new(1.5, tokens::muted_color(dark)),
        ));
    }
    response
}
