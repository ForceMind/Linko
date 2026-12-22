//! Fixed, local presentation assets. No screen capture, network or native input.
use eframe::egui::{self, ColorImage, Rect, TextureHandle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceKind {
    Laptop,
    Desktop,
    Unknown,
}

pub(super) fn local_device_kind() -> DeviceKind {
    super::device_hardware::local_device_kind()
}

struct DecodedDevice {
    image: ColorImage,
    uv: Rect,
    aspect: f32,
}

#[derive(Clone)]
pub(super) struct DeviceArt {
    pub texture: TextureHandle,
    pub uv: Rect,
    pub aspect: f32,
}

fn decode(bytes: &[u8]) -> Option<DecodedDevice> {
    let icon = eframe::icon_data::from_png_bytes(bytes).ok()?;
    let width = icon.width as usize;
    let height = icon.height as usize;
    if width == 0 || height == 0 || width > 2048 || height > 2048 {
        return None;
    }
    let mut minimum = [width, height];
    let mut maximum = [0, 0];
    for (index, pixel) in icon.rgba.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] >= 160 {
            let x = index % width;
            let y = index / width;
            minimum[0] = minimum[0].min(x);
            minimum[1] = minimum[1].min(y);
            maximum[0] = maximum[0].max(x + 1);
            maximum[1] = maximum[1].max(y + 1);
        }
    }
    if maximum[0] <= minimum[0] || maximum[1] <= minimum[1] {
        return None;
    }
    let uv = Rect::from_min_max(
        egui::pos2(
            minimum[0] as f32 / width as f32,
            minimum[1] as f32 / height as f32,
        ),
        egui::pos2(
            maximum[0] as f32 / width as f32,
            maximum[1] as f32 / height as f32,
        ),
    );
    Some(DecodedDevice {
        image: ColorImage::from_rgba_unmultiplied([width, height], &icon.rgba),
        uv,
        aspect: (maximum[0] - minimum[0]) as f32 / (maximum[1] - minimum[1]) as f32,
    })
}

/// Illustrates the two ends of a handoff. Runtime state is reported by the caller.
pub(super) fn handoff_art(ui: &mut egui::Ui, symbol: super::icons::Icon) {
    handoff_art_with_height(ui, symbol, 194.0);
}

pub(super) fn handoff_art_with_height(ui: &mut egui::Ui, symbol: super::icons::Icon, max: f32) {
    let width = ui.available_width();
    let height = (width * 0.27).max(88.0).min(max);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let center = rect.center();
    let offset = (rect.width() * 0.26).min(190.0);
    let painter = ui.painter_at(rect);
    for (x, kind) in [(-offset, DeviceKind::Laptop), (offset, DeviceKind::Desktop)] {
        let image = if kind == DeviceKind::Desktop {
            peer_screen(ui.ctx())
        } else {
            device_art(ui.ctx(), kind)
        };
        if let Some(art) = image {
            let height = (rect.height() * 0.84).min(offset * 1.62 / art.aspect);
            let size = egui::vec2(height * art.aspect, height);
            let bounds = Rect::from_center_size(center + egui::vec2(x, 0.0), size);
            painter.image(art.texture.id(), bounds, art.uv, egui::Color32::WHITE);
        }
    }
    let icon = Rect::from_center_size(center, egui::Vec2::splat(36.0));
    let ink = super::desktop_style::tokens::accent_color(ui.visuals().dark_mode);
    symbol.paint(&painter, icon, ink);
}

fn asset(kind: DeviceKind) -> Option<(&'static str, &'static [u8])> {
    match kind {
        DeviceKind::Laptop => Some((
            "linko-laptop-device-art",
            include_bytes!("../assets/devices/local-laptop.png"),
        )),
        DeviceKind::Desktop => Some((
            "linko-desktop-device-art",
            include_bytes!("../assets/devices/desktop-monitor.png"),
        )),
        DeviceKind::Unknown => None,
    }
}

pub(super) fn device_art(ctx: &egui::Context, kind: DeviceKind) -> Option<DeviceArt> {
    let (name, bytes) = asset(kind)?;
    cached_art(ctx, name, bytes)
}

/// The illustration denotes the remote screen, never a hardware identification.
pub(super) fn peer_screen(ctx: &egui::Context) -> Option<DeviceArt> {
    cached_art(
        ctx,
        "linko-peer-screen",
        include_bytes!("../assets/devices/peer-screen.png"),
    )
}

fn cached_art(ctx: &egui::Context, name: &'static str, bytes: &[u8]) -> Option<DeviceArt> {
    let key = egui::Id::unique(name);
    if let Some(cached) = ctx.data(|memory| memory.get_temp::<Option<DeviceArt>>(key)) {
        return cached;
    }
    // Texture upload consumes the decoded pixels. Only the handle and artwork
    // geometry remain in application state, once per egui context.
    let art = decode(bytes).map(|decoded| DeviceArt {
        texture: ctx.load_texture(name, decoded.image, egui::TextureOptions::LINEAR),
        uv: decoded.uv,
        aspect: decoded.aspect,
    });
    ctx.data_mut(|memory| memory.insert_temp(key, art.clone()));
    art
}

/// One local atlas, shared across pages. Cut out the white studio backdrop
/// at the texture edges so the same assets work on both light and dark cards.
pub(super) fn v3_art(ui: &egui::Ui, rect: Rect, name: &str) {
    if !ui.is_rect_visible(rect) || !rect.is_positive() {
        return;
    }
    let (x, y, w, h) = match name {
        "folder" => (65., 6., 520., 418.),
        "clipboard" => (700., 6., 470., 418.),
        "microphone" => (118., 428., 406., 432.),
        "gear" => (704., 428., 470., 432.),
        "mouse" => (65., 873., 520., 373.),
        "mountain" => (667., 895., 547., 300.),
        _ => return,
    };
    let key = egui::Id::unique("linko-controls-atlas");
    let cached = ui.ctx().data(|m| m.get_temp::<TextureHandle>(key));
    let texture = cached.unwrap_or_else(|| {
        let bytes = include_bytes!("../assets/devices/controls.png");
        let mut icon = eframe::icon_data::from_png_bytes(bytes).expect("bundled control atlas");
        let size = [icon.width as usize, icon.height as usize];
        for (i, pixel) in icon.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i % size[0];
            let y = i / size[0];
            if x > size[0] / 2 && y > size[1] * 7 / 10 {
                continue;
            }
            let low = pixel[0].min(pixel[1]).min(pixel[2]);
            if low > 227 {
                pixel[3] = 247_u8.saturating_sub(low).saturating_mul(13);
            }
        }
        let image = ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
        let texture = ui
            .ctx()
            .load_texture("linko-controls", image, Default::default());
        ui.ctx().data_mut(|m| m.insert_temp(key, texture.clone()));
        texture
    });
    let uv = Rect::from_min_size(egui::pos2(x / 1254., y / 1254.), egui::vec2(w, h) / 1254.);
    let scale = (rect.width() / w).min(rect.height() / h);
    let dest = Rect::from_center_size(rect.center(), egui::vec2(w, h) * scale);
    ui.painter()
        .image(texture.id(), dest, uv, egui::Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_device_assets_decode_to_bounded_transparent_images() {
        let peer = decode(include_bytes!("../assets/devices/peer-screen.png")).unwrap();
        assert!(peer.aspect > 1.0 && peer.aspect < 2.5);
        for kind in [DeviceKind::Laptop, DeviceKind::Desktop] {
            let (_, bytes) = asset(kind).unwrap();
            let source = decode(bytes).expect("bundled device image must decode");
            assert!(source.image.width() <= 2048 && source.image.height() <= 2048);
            assert!(source.image.pixels.iter().any(|pixel| pixel.a() == 0));
            assert!(source.aspect.is_finite() && source.aspect > 0.5 && source.aspect < 3.0);
            assert!(source.uv.is_positive());
            assert!(
                Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)).contains_rect(source.uv)
            );
        }
    }

    #[test]
    fn repeated_device_reads_reuse_context_texture_uploads() {
        let ctx = crate::tests::ui_context();
        let mut previous = None;
        for _ in 0..3 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let first = device_art(ui.ctx(), DeviceKind::Laptop).unwrap();
                let second = device_art(ui.ctx(), DeviceKind::Laptop).unwrap();
                let desktop = device_art(ui.ctx(), DeviceKind::Desktop).unwrap();
                assert_eq!(first.texture.id(), second.texture.id());
                assert_ne!(first.texture.id(), desktop.texture.id());
                assert!(device_art(ui.ctx(), DeviceKind::Unknown).is_none());
                if let Some(id) = previous {
                    assert_eq!(first.texture.id(), id);
                }
                previous = Some(first.texture.id());
            });
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn unknown_type_never_decodes_or_uploads_a_desktop_or_laptop_asset() {
        assert!(asset(DeviceKind::Unknown).is_none());
        assert!(device_art(&crate::tests::ui_context(), DeviceKind::Unknown).is_none());
    }
}
