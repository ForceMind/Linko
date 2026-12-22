//! The sharing overview uses the existing, independently authorized jobs.
use super::{
    data_access,
    desktop_style::{self, tokens, Tone},
    icons::Icon,
    App, Page,
};
use eframe::egui::{self, vec2, Align, Color32, Layout, Rect, Sense};

fn art_title(ui: &mut egui::Ui, art: &str, label: &str) {
    ui.horizontal(|ui| {
        let width = (ui.available_width() * 0.43).min(130.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, 88.0), Sense::hover());
        crate::visual_assets::v3_art(ui, rect, art);
        ui.label(desktop_style::semibold(label, 22.0));
    });
    ui.add_space(10.0);
}

impl App {
    pub(super) fn sharing_overview(&mut self, ui: &mut egui::Ui) {
        self.sharing_peer_header(ui);
        ui.add_space(12.0);
        desktop_style::card(ui).inner_margin(18.0).show(ui, |ui| {
            let height = (ui.ctx().viewport_rect().height() * 0.33).clamp(185.0, 320.0);
            let width = ui.available_width();
            ui.set_min_width(width);
            if width >= 630.0 {
                let artwork_width = (width * 0.59).max(240.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 24.0;
                    self.sharing_preview(ui, artwork_width, height);
                    let controls_width = ui.available_width().max(1.0);
                    ui.allocate_ui_with_layout(
                        vec2(controls_width, height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.add_space((height - 172.0).max(0.0) / 2.0);
                            self.sharing_window_controls(ui);
                        },
                    );
                });
            } else {
                self.sharing_preview(ui, width, height);
                ui.add_space(14.0);
                self.sharing_window_controls(ui);
            }
        });
        ui.add_space(14.0);
        if ui.available_width() >= 675.0 {
            ui.columns(3, |columns| {
                self.sharing_files(&mut columns[0]);
                self.sharing_clipboard(&mut columns[1]);
                self.sharing_microphone(&mut columns[2]);
            });
        } else {
            self.sharing_files(ui);
            ui.add_space(12.0);
            self.sharing_clipboard(ui);
            ui.add_space(12.0);
            self.sharing_microphone(ui);
        }
    }

    fn sharing_peer_header(&mut self, ui: &mut egui::Ui) {
        desktop_style::card(ui).inner_margin(12.0).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let paired = self.config.fingerprint.is_some();
                let (status, tone) = if self.pairing_pending() {
                    ("待核验", Tone::Warning)
                } else if self.connected {
                    ("已连接", Tone::Good)
                } else if paired {
                    ("已配对", Tone::Neutral)
                } else {
                    ("未配对", Tone::Neutral)
                };
                desktop_style::pill(ui, status, tone);
                if paired {
                    let width = (ui.available_width() - 136.0).max(1.0);
                    ui.add_sized(
                        vec2(width, 26.0),
                        egui::Label::new(desktop_style::semibold(&self.config.peer_name, 19.0))
                            .truncate(),
                    );
                } else if ui
                    .add_enabled(self.idle_writable(), egui::Button::new("添加电脑"))
                    .clicked()
                {
                    self.workspace_action(super::desktop_state::Action::AddDevice);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("传输记录").clicked() {
                        self.navigate_to(Page::Transfers);
                    }
                });
            });
        });
    }

    fn sharing_preview(&self, ui: &mut egui::Ui, width: f32, height: f32) {
        let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let painter = ui.painter_at(area);
        if self.window_view.active() {
            // Pending jobs and expired frames never show illustrative or stale content.
            painter.rect_filled(area, 12.0, Color32::from_rgb(31, 31, 42));
            if !self.window_view.preview(ui, area.shrink(5.0)) {
                painter.text(
                    area.center(),
                    egui::Align2::CENTER_CENTER,
                    "等待窗口",
                    egui::FontId::proportional(16.0),
                    Color32::LIGHT_GRAY,
                );
            }
        } else {
            painter.rect_filled(area, 12.0, desktop_style::selection_colors(ui).0);
            let title = Rect::from_min_size(area.min, vec2(area.width(), 29.0));
            let color = ui.visuals().text_color();
            for (i, dot) in [
                Color32::from_rgb(233, 91, 103),
                Color32::from_rgb(234, 184, 77),
                Color32::from_rgb(92, 184, 133),
            ]
            .into_iter()
            .enumerate()
            {
                painter.circle_filled(title.min + vec2(13.0 + 13.0 * i as f32, 14.5), 4.0, dot);
            }
            painter.text(
                title.min + vec2(60.0, 14.5),
                egui::Align2::LEFT_CENTER,
                "示意窗口",
                egui::FontId::proportional(12.0),
                color,
            );
            let image = Rect::from_min_max(
                egui::pos2(area.min.x + 5.0, title.max.y),
                area.max - vec2(5.0, 5.0),
            );
            crate::visual_assets::v3_art(ui, image, "mountain");
        }
    }

    fn sharing_window_controls(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
        Icon::Device.paint(
            ui.painter(),
            rect,
            tokens::accent_color(ui.visuals().dark_mode),
        );
        ui.add_space(7.0);
        ui.label(desktop_style::semibold("窗口共享", 24.0));
        ui.label("仅观看 · 最多 10 分钟");
        ui.add_space(14.0);
        self.window_controls(ui);
    }

    fn sharing_files(&mut self, ui: &mut egui::Ui) {
        desktop_style::card(ui).inner_margin(16.0).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(165.0);
            art_title(ui, "folder", "文件");
            let mut files = std::mem::take(&mut self.file_panel);
            let task = files.sharing_summary(self, ui);
            self.file_panel = files;
            if !task && !self.file_panel.is_active() {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("发送 / 接收").clicked() {
                        self.navigate_to(Page::Transfers);
                    }
                    let ready = cfg!(any(all(windows, target_env = "msvc"), target_os = "macos"))
                        && data_access::ready(self)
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
                });
            } else if ui.button("查看文件任务").clicked() {
                self.navigate_to(Page::Transfers);
            }
        });
    }

    fn sharing_clipboard(&mut self, ui: &mut egui::Ui) {
        desktop_style::card(ui).inner_margin(16.0).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(165.0);
            art_title(ui, "clipboard", "剪贴板");
            #[cfg(any(windows, target_os = "macos"))]
            let active = self.clipboard_panel.is_active();
            #[cfg(not(any(windows, target_os = "macos")))]
            let active = false;
            ui.horizontal_wrapped(|ui| {
                let label = if active {
                    "查看请求"
                } else {
                    "发送 / 接收"
                };
                if ui.button(label).clicked() {
                    self.navigate_to(Page::Clipboard);
                }
                ui.weak("纯文本 · PNG");
            });
        });
    }

    fn sharing_microphone(&mut self, ui: &mut egui::Ui) {
        desktop_style::card(ui).inner_margin(16.0).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(165.0);
            art_title(ui, "microphone", "麦克风");
            ui.horizontal_wrapped(|ui| {
                #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                {
                    if self.audio_panel.microphone_available(ui.ctx()) {
                        if ui.button("屏跃麦克风").clicked() {
                            self.audio_panel.select_microphone(true);
                            self.navigate_to(Page::Audio);
                        }
                    } else {
                        ui.add_enabled(false, egui::Button::new("未安装"));
                    }
                }
                #[cfg(not(any(all(windows, target_env = "msvc"), target_os = "macos")))]
                ui.add_enabled(false, egui::Button::new("未安装"));
                if ui.button("本机扬声器").clicked() {
                    #[cfg(any(all(windows, target_env = "msvc"), target_os = "macos"))]
                    self.audio_panel.select_microphone(false);
                    self.navigate_to(Page::Audio);
                }
            });
        });
    }
}
