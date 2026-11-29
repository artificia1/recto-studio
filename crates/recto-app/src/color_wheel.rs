use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Mesh, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Vec2,
};

use crate::theme_icons::{
    parse_color32, ACCENT_CYAN, BG_INPUT, BORDER_LIGHT, BORDER_SUBTLE, TEXT_MUTED,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorTarget {
    Fill,
    Stroke,
    Text,
}

impl ColorTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fill => "Fill",
            Self::Stroke => "Stroke",
            Self::Text => "Text",
        }
    }
}

pub struct ColorWheelState {
    pub hue: f32,
    pub sat: f32,
    pub val: f32,
    pub target: ColorTarget,
    wheel_tex: Option<TextureHandle>,
    cached_val_bucket: i32,
    last_synced_hex: String,
}

impl Default for ColorWheelState {
    fn default() -> Self {
        let (h, s, v) = srgb_to_hsv(0x0D, 0x99, 0xFF);
        Self {
            hue: h,
            sat: s,
            val: v,
            target: ColorTarget::Fill,
            wheel_tex: None,
            cached_val_bucket: -1,
            last_synced_hex: "#0d99ff".into(),
        }
    }
}

impl ColorWheelState {
    pub fn sync_from_hex(&mut self, hex: &str) {
        let norm = hex.trim().to_ascii_lowercase();
        if norm == self.last_synced_hex {
            return;
        }
        if let Some(c) = parse_color32(&norm, 1.0) {
            let (h, s, v) = srgb_to_hsv(c.r(), c.g(), c.b());
            self.hue = h;
            self.sat = s;
            self.val = v;
            self.last_synced_hex = norm;
        }
    }

    pub fn current_hex(&self) -> String {
        let [r, g, b] = hsv_to_srgb(self.hue, self.sat, self.val);
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    pub fn current_color32(&self) -> Color32 {
        let [r, g, b] = hsv_to_srgb(self.hue, self.sat, self.val);
        Color32::from_rgb(r, g, b)
    }

    fn ensure_wheel_texture(&mut self, ctx: &egui::Context) -> &TextureHandle {
        let bucket = (self.val.clamp(0.0, 1.0) * 100.0).round() as i32;
        if self.wheel_tex.is_none() || self.cached_val_bucket != bucket {
            let size = 160usize;
            let mut pixels = vec![Color32::TRANSPARENT; size * size];
            let center = (size as f32 - 1.0) * 0.5;
            let radius = center - 2.0;
            for py in 0..size {
                let dy = py as f32 - center;
                for px in 0..size {
                    let dx = px as f32 - center;
                    let dist = dx.hypot(dy);
                    if dist <= radius + 1.0 {
                        let s = (dist / radius).clamp(0.0, 1.0);
                        let mut angle = dy.atan2(dx) / std::f32::consts::TAU;
                        if angle < 0.0 {
                            angle += 1.0;
                        }
                        let [r, g, b] = hsv_to_srgb(angle, s, self.val);
                        let alpha = if dist > radius {
                            ((1.0 - (dist - radius)).clamp(0.0, 1.0) * 255.0).round() as u8
                        } else {
                            255
                        };
                        pixels[py * size + px] = Color32::from_rgba_unmultiplied(r, g, b, alpha);
                    }
                }
            }
            let img = ColorImage {
                size: [size, size],
                source_size: Vec2::splat(size as f32),
                pixels,
            };
            self.wheel_tex =
                Some(ctx.load_texture("recto-color-wheel", img, TextureOptions::LINEAR));
            self.cached_val_bucket = bucket;
        }
        self.wheel_tex.as_ref().expect("color wheel texture")
    }

    /// Renders interactive circular HSV wheel + Value bar + Target selector.
    /// Returns `(live_changed, drag_released, hex)`.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> (bool, bool, String) {
        let mut changed = false;
        let mut released = false;

        ui.horizontal(|ui| {
            for tgt in [ColorTarget::Fill, ColorTarget::Stroke, ColorTarget::Text] {
                let sel = self.target == tgt;
                if ui.selectable_label(sel, tgt.label()).clicked() {
                    self.target = tgt;
                }
            }
        });
        ui.add_space(4.0);

        let wheel_size = 152.0;
        let ctx = ui.ctx().clone();
        let tex_id = self.ensure_wheel_texture(&ctx).id();

        let (wheel_rect, wheel_resp) =
            ui.allocate_exact_size(Vec2::splat(wheel_size), Sense::click_and_drag());
        ui.painter().image(
            tex_id,
            wheel_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        let center = wheel_rect.center();
        let radius = wheel_size * 0.5 - 2.5;
        ui.painter()
            .circle_stroke(center, radius, Stroke::new(1.2, BORDER_LIGHT));

        if wheel_resp.clicked() || wheel_resp.dragged() {
            if let Some(pos) = wheel_resp.interact_pointer_pos() {
                let d = pos - center;
                let mut angle = d.y.atan2(d.x) / std::f32::consts::TAU;
                if angle < 0.0 {
                    angle += 1.0;
                }
                self.hue = angle;
                self.sat = (d.length() / radius).clamp(0.0, 1.0);
                changed = true;
            }
        }
        if wheel_resp.drag_stopped() {
            released = true;
        }

        // Crosshair reticle at (hue, sat)
        let theta = self.hue * std::f32::consts::TAU;
        let knob = Pos2::new(
            center.x + radius * self.sat * theta.cos(),
            center.y + radius * self.sat * theta.sin(),
        );
        ui.painter()
            .circle_filled(knob, 5.5, self.current_color32());
        ui.painter()
            .circle_stroke(knob, 5.5, Stroke::new(1.8, Color32::WHITE));
        ui.painter()
            .circle_stroke(knob, 6.8, Stroke::new(1.0, Color32::from_black_alpha(180)));

        ui.add_space(5.0);

        // Brightness / Value horizontal gradient slider
        let (val_rect, val_resp) =
            ui.allocate_exact_size(Vec2::new(wheel_size, 14.0), Sense::click_and_drag());
        let [fr, fg, fb] = hsv_to_srgb(self.hue, self.sat, 1.0);
        let full_col = Color32::from_rgb(fr, fg, fb);
        let mut mesh = Mesh::default();
        let inner = val_rect.shrink(1.0);
        mesh.colored_vertex(inner.left_top(), Color32::BLACK);
        mesh.colored_vertex(inner.left_bottom(), Color32::BLACK);
        mesh.colored_vertex(inner.right_top(), full_col);
        mesh.colored_vertex(inner.right_bottom(), full_col);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(2, 1, 3);
        ui.painter().add(Shape::mesh(mesh));
        ui.painter().rect_stroke(
            val_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, BORDER_SUBTLE),
            StrokeKind::Outside,
        );

        if val_resp.clicked() || val_resp.dragged() {
            if let Some(pos) = val_resp.interact_pointer_pos() {
                self.val = ((pos.x - inner.min.x) / inner.width().max(1.0)).clamp(0.0, 1.0);
                changed = true;
            }
        }
        if val_resp.drag_stopped() {
            released = true;
        }

        let vx = inner.min.x + self.val * inner.width();
        ui.painter().rect_stroke(
            Rect::from_center_size(Pos2::new(vx, val_rect.center().y), Vec2::new(6.0, 16.0)),
            CornerRadius::same(2),
            Stroke::new(1.8, Color32::WHITE),
            StrokeKind::Outside,
        );

        ui.add_space(4.0);
        let hex = self.current_hex();
        self.last_synced_hex = hex.clone();

        ui.horizontal(|ui| {
            let (sw_r, _) = ui.allocate_exact_size(Vec2::new(28.0, 20.0), Sense::hover());
            ui.painter()
                .rect_filled(sw_r, CornerRadius::same(4), self.current_color32());
            ui.painter().rect_stroke(
                sw_r,
                CornerRadius::same(4),
                Stroke::new(1.0, BORDER_LIGHT),
                StrokeKind::Outside,
            );
            let mut hex_edit = hex.clone();
            let resp = ui.add_sized([84.0, 20.0], egui::TextEdit::singleline(&mut hex_edit));
            if resp.changed() {
                if let Some(c) = parse_color32(&hex_edit, 1.0) {
                    let (h, s, v) = srgb_to_hsv(c.r(), c.g(), c.b());
                    self.hue = h;
                    self.sat = s;
                    self.val = v;
                    changed = true;
                }
            }
            if resp.lost_focus() {
                released = true;
            }
            ui.label(
                egui::RichText::new(format!("{}%", (self.val * 100.0).round() as i32))
                    .size(10.5)
                    .color(TEXT_MUTED),
            );
        });

        let _ = (ACCENT_CYAN, BG_INPUT);
        (changed, released, self.current_hex())
    }
}

pub fn hsv_to_srgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

pub fn srgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    let h = if d < 1e-5 {
        0.0
    } else if (max - rf).abs() < 1e-5 {
        ((gf - bf) / d).rem_euclid(6.0) / 6.0
    } else if (max - gf).abs() < 1e-5 {
        ((bf - rf) / d + 2.0) / 6.0
    } else {
        ((rf - gf) / d + 4.0) / 6.0
    };
    let s = if max < 1e-5 { 0.0 } else { d / max };
    (h, s, max)
}
