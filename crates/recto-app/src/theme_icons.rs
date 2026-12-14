use egui::{
    self,
    style::{Selection, Widgets},
    Color32, CornerRadius, Margin, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, Visuals,
};
use recto_core::appearance::{Accent, Appearance, ButtonStyle, PasteboardTone, Theme};

use crate::studio::ToolMode;

pub const BG_APP: Color32 = Color32::from_gray(0x18);
pub const BG_PANEL: Color32 = Color32::from_gray(0x22);
pub const BG_CONTROL: Color32 = Color32::from_gray(0x1c);
pub const BG_INPUT: Color32 = Color32::from_gray(0x11);
pub const BG_HOVER: Color32 = Color32::from_gray(0x2e);
pub const BORDER_SUBTLE: Color32 = Color32::from_gray(0x33);
pub const BORDER_LIGHT: Color32 = Color32::from_gray(0x44);
pub const TEXT_PRIMARY: Color32 = Color32::from_gray(0xe6);
pub const TEXT_MUTED: Color32 = Color32::from_gray(0x8e);
pub const ACCENT_CYAN: Color32 = Color32::from_rgb(0x0D, 0x99, 0xFF);
pub const ACCENT_WARM: Color32 = Color32::from_rgb(0xE0, 0x7A, 0x5F);
pub const ACCENT_MAGENTA: Color32 = Color32::from_rgb(0xB5, 0x17, 0x9E);
pub const ACCENT_BLEED: Color32 = Color32::from_rgb(0xE6, 0x39, 0x46);

pub fn pasteboard_color(tone: PasteboardTone, theme: Theme) -> Color32 {
    match (tone, theme) {
        (PasteboardTone::Charcoal, Theme::Oled) => Color32::from_gray(6),
        (PasteboardTone::Charcoal, Theme::Midnight) => rgb(0x101521),
        (PasteboardTone::Charcoal, Theme::Dark | Theme::System) => BG_APP,
        _ => parse_color32(tone.hex(), 1.0).unwrap_or(BG_APP),
    }
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub fn apply_studio_style(ctx: &egui::Context, appearance: &Appearance) {
    let theme = appearance.theme;
    let light = theme == Theme::Light;
    let egui_theme = if light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    let mut style = (*ctx.style_of(egui_theme)).clone();
    let height = if appearance.compact { 18.0 } else { 22.0 };
    style.spacing.item_spacing = Vec2::new(5.0, 4.0);
    style.spacing.button_padding = Vec2::new(6.0, 2.0);
    style.spacing.interact_size = Vec2::new(22.0, height);
    style.spacing.window_margin = Margin::same(10);
    style.spacing.menu_margin = Margin::same(5);
    style.spacing.indent = 12.0;
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(12.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(11.5));

    let [panel, bar, input, hover, border, strong_border, text, muted, blue] = match theme {
        Theme::Light => [
            0xf6f8fb, 0xedf1f6, 0xffffff, 0xe5eaf1, 0xc9d1dd, 0xaab6c6, 0x202938, 0x4d5a6d,
            0x0069ab,
        ]
        .map(rgb),
        Theme::Midnight => [
            0x1a2334, 0x151d2b, 0x121a28, 0x27364f, 0x30405b, 0x475d7e, 0xe9effa, 0xa7b6cc,
            0x74bcff,
        ]
        .map(rgb),
        Theme::Oled => [
            0, 0, 0x0b0b0d, 0x17171b, 0x28282c, 0x404047, 0xf3f3f5, 0xb0b0bb, 0x65bfff,
        ]
        .map(rgb),
        _ => [
            BG_PANEL,
            BG_CONTROL,
            BG_INPUT,
            BG_HOVER,
            BORDER_SUBTLE,
            BORDER_LIGHT,
            TEXT_PRIMARY,
            TEXT_MUTED,
            ACCENT_CYAN,
        ],
    };
    let accent = match (appearance.accent, light) {
        (Accent::Blue, _) => blue,
        (Accent::Jade, true) => rgb(0x006b53),
        (Accent::Jade, false) => rgb(0x46d4af),
        (Accent::Violet, true) => rgb(0x6142aa),
        (Accent::Violet, false) => rgb(0xbaa6ff),
        (Accent::Amber, true) => rgb(0x815008),
        (Accent::Amber, false) => rgb(0xf0bc67),
        (Accent::Custom, _) => parse_color32(&appearance.custom_accent, 1.0)
            .map_or(blue, |color| blend_color(color, text, 0.45)),
    };
    let mut visuals = if light {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    visuals.panel_fill = panel;
    visuals.window_fill = panel;
    visuals.window_stroke = Stroke::new(1.0, strong_border);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.menu_corner_radius = CornerRadius::same(4);
    visuals.faint_bg_color = bar;
    visuals.extreme_bg_color = input;
    visuals.code_bg_color = input;
    visuals.hyperlink_color = accent;
    visuals.selection = Selection {
        bg_fill: blend_color(panel, accent, 0.23),
        stroke: Stroke::new(1.0, accent),
    };

    let mut widgets = if light {
        Widgets::light()
    } else {
        Widgets::dark()
    };
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, border);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, text);
    widgets.inactive.weak_bg_fill = match appearance.button_style {
        ButtonStyle::Minimal => Color32::TRANSPARENT,
        ButtonStyle::Glass => blend_color(input, accent, 0.12),
        ButtonStyle::Classic => input,
    };
    widgets.inactive.bg_fill = input;
    widgets.inactive.bg_stroke = Stroke::new(1.0, border);
    widgets.inactive.fg_stroke = Stroke::new(1.0, text);
    widgets.hovered.weak_bg_fill = hover;
    widgets.hovered.bg_fill = hover;
    widgets.hovered.bg_stroke = Stroke::new(1.0, strong_border);
    widgets.hovered.fg_stroke = Stroke::new(1.0, text);
    widgets.active.weak_bg_fill = visuals.selection.bg_fill;
    widgets.active.bg_fill = visuals.selection.bg_fill;
    widgets.active.bg_stroke = visuals.selection.stroke;
    widgets.active.fg_stroke = Stroke::new(1.0, text);
    widgets.open = widgets.hovered;
    for widget in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(4);
    }
    visuals.widgets = widgets;
    visuals.weak_text_color = Some(muted);
    style.visuals = visuals;
    ctx.set_style_of(egui_theme, style);
    ctx.set_theme(egui_theme);
}

fn blend_color(from: Color32, to: Color32, amount: f32) -> Color32 {
    let blend =
        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Color32::from_rgb(
        blend(from.r(), to.r()),
        blend(from.g(), to.g()),
        blend(from.b(), to.b()),
    )
}

pub(crate) fn style_inspector_controls(style: &mut egui::Style) {
    let visuals = &mut style.visuals;
    visuals.button_frame = true;
    let panel = visuals.panel_fill;
    let widgets = &mut visuals.widgets;
    let border = widgets.hovered.bg_stroke.color;
    let surface = widgets.inactive.weak_bg_fill;
    widgets.inactive.weak_bg_fill = if surface == Color32::TRANSPARENT {
        blend_color(panel, border, 0.12)
    } else {
        blend_color(surface, border, 0.08)
    };
    widgets.inactive.bg_stroke = Stroke::new(1.0, blend_color(panel, border, 0.78));
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    for widget in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(7);
        widget.expansion = 0.0;
    }
}

pub(crate) fn inspector_choice(label: &str, selected: bool) -> egui::Button<'_> {
    egui::Button::selectable(selected, label)
        .frame(true)
        .frame_when_inactive(true)
}

pub fn paint_tool_icon(painter: &Painter, center: Pos2, tool: ToolMode, color: Color32) {
    let s = 7.0;
    let stroke = Stroke::new(1.5, color);
    match tool {
        ToolMode::Select => {
            let pts = vec![
                Pos2::new(center.x - 4.5, center.y - 6.5),
                Pos2::new(center.x - 4.5, center.y + 5.5),
                Pos2::new(center.x - 1.0, center.y + 2.2),
                Pos2::new(center.x + 2.2, center.y + 6.5),
                Pos2::new(center.x + 3.8, center.y + 5.6),
                Pos2::new(center.x + 0.8, center.y + 1.3),
                Pos2::new(center.x + 5.2, center.y + 1.3),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        ToolMode::DirectSelect => {
            let pts = vec![
                Pos2::new(center.x - 4.5, center.y - 6.5),
                Pos2::new(center.x - 4.5, center.y + 5.0),
                Pos2::new(center.x - 0.5, center.y + 1.5),
                Pos2::new(center.x + 5.0, center.y + 1.5),
                Pos2::new(center.x - 4.5, center.y - 6.5),
            ];
            painter.add(egui::Shape::line(pts, stroke));
            painter.rect_filled(
                Rect::from_center_size(Pos2::new(center.x + 4.0, center.y + 5.0), Vec2::splat(3.0)),
                CornerRadius::ZERO,
                color,
            );
        }
        ToolMode::Text => {
            painter.line_segment(
                [
                    Pos2::new(center.x - 5.5, center.y - 5.5),
                    Pos2::new(center.x + 5.5, center.y - 5.5),
                ],
                Stroke::new(2.0, color),
            );
            painter.line_segment(
                [
                    Pos2::new(center.x, center.y - 5.5),
                    Pos2::new(center.x, center.y + 6.0),
                ],
                Stroke::new(2.0, color),
            );
            painter.line_segment(
                [
                    Pos2::new(center.x - 3.0, center.y + 6.0),
                    Pos2::new(center.x + 3.0, center.y + 6.0),
                ],
                stroke,
            );
        }
        ToolMode::Rectangle => {
            let r = Rect::from_center_size(center, Vec2::new(13.0, 11.0));
            painter.rect_stroke(r, CornerRadius::same(1), stroke, StrokeKind::Middle);
        }
        ToolMode::Ellipse => {
            painter.circle_stroke(center, 6.2, stroke);
        }
        ToolMode::Line => {
            painter.line_segment(
                [
                    Pos2::new(center.x - s, center.y + s - 1.0),
                    Pos2::new(center.x + s, center.y - s + 1.0),
                ],
                Stroke::new(1.8, color),
            );
        }
        ToolMode::Pen => {
            let nib = vec![
                Pos2::new(center.x, center.y - 6.8),
                Pos2::new(center.x + 5.0, center.y + 1.5),
                Pos2::new(center.x + 2.5, center.y + 6.0),
                Pos2::new(center.x - 2.5, center.y + 6.0),
                Pos2::new(center.x - 5.0, center.y + 1.5),
                Pos2::new(center.x, center.y - 6.8),
            ];
            painter.add(egui::Shape::line(nib, stroke));
            painter.circle_filled(Pos2::new(center.x, center.y), 1.4, color);
        }
        ToolMode::Table => {
            let r = Rect::from_center_size(center, Vec2::new(13.0, 11.0));
            painter.rect_stroke(r, CornerRadius::ZERO, stroke, StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(r.min.x, center.y - 1.5),
                    Pos2::new(r.max.x, center.y - 1.5),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(center.x - 2.0, r.min.y),
                    Pos2::new(center.x - 2.0, r.max.y),
                ],
                stroke,
            );
        }
        ToolMode::Image => {
            let r = Rect::from_center_size(center, Vec2::new(13.0, 11.0));
            painter.rect_stroke(r, CornerRadius::same(1), stroke, StrokeKind::Middle);
            painter.line_segment([r.left_top(), r.right_bottom()], stroke);
            painter.line_segment([r.right_top(), r.left_bottom()], stroke);
        }
        ToolMode::Equation => {
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                "∑",
                egui::FontId::proportional(14.0),
                color,
            );
        }
        ToolMode::Barcode => {
            for (dx, w) in [(-5.0, 2.0), (-1.5, 1.2), (1.0, 2.2), (4.5, 1.3)] {
                painter.line_segment(
                    [
                        Pos2::new(center.x + dx, center.y - 5.0),
                        Pos2::new(center.x + dx, center.y + 5.0),
                    ],
                    Stroke::new(w, color),
                );
            }
        }
        ToolMode::Eyedropper => {
            painter.line_segment(
                [
                    Pos2::new(center.x - 5.0, center.y + 5.0),
                    Pos2::new(center.x + 3.0, center.y - 3.0),
                ],
                Stroke::new(2.0, color),
            );
            painter.circle_filled(Pos2::new(center.x + 4.5, center.y - 4.5), 2.5, color);
        }
        ToolMode::Measure => {
            let r = Rect::from_center_size(center, Vec2::new(14.0, 6.0));
            painter.rect_stroke(r, CornerRadius::ZERO, stroke, StrokeKind::Middle);
            for dx in [-4.0, 0.0, 4.0] {
                painter.line_segment(
                    [
                        Pos2::new(center.x + dx, r.min.y),
                        Pos2::new(center.x + dx, r.min.y + 3.0),
                    ],
                    stroke,
                );
            }
        }
        ToolMode::Hand => {
            let palm =
                Rect::from_center_size(Pos2::new(center.x, center.y + 2.0), Vec2::new(8.0, 7.0));
            painter.rect_stroke(palm, CornerRadius::same(2), stroke, StrokeKind::Middle);
            for dx in [-3.0, -1.0, 1.0, 3.0] {
                painter.line_segment(
                    [
                        Pos2::new(center.x + dx, center.y - 1.5),
                        Pos2::new(center.x + dx, center.y - 6.0),
                    ],
                    stroke,
                );
            }
        }
        ToolMode::Zoom => {
            let c = Pos2::new(center.x - 1.5, center.y - 1.5);
            painter.circle_stroke(c, 4.8, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x + 3.4, c.y + 3.4),
                    Pos2::new(center.x + 6.5, center.y + 6.5),
                ],
                Stroke::new(2.0, color),
            );
        }
    }
}

pub fn parse_color32(hex: &str, opacity: f64) -> Option<Color32> {
    let trimmed = hex.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("transparent")
    {
        return None;
    }
    let clean = trimmed.trim_start_matches('#');
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some([c, m, y, k]) = recto_layout::color::explicit_cmyk(trimmed) {
        let display = |ink: f64| ((1.0 - ink / 100.0) * (1.0 - k / 100.0) * 255.0).round() as u8;
        return Some(Color32::from_rgba_unmultiplied(
            display(c),
            display(m),
            display(y),
            alpha,
        ));
    }
    if !clean.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    match clean.len() {
        3 => {
            let r = u8::from_str_radix(&clean[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&clean[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&clean[2..3], 16).ok()? * 17;
            Some(Color32::from_rgba_unmultiplied(r, g, b, alpha))
        }
        6 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            Some(Color32::from_rgba_unmultiplied(r, g, b, alpha))
        }
        8 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            let a = u8::from_str_radix(&clean[6..8], 16).ok()?;
            let scaled = ((u16::from(a) * u16::from(alpha)) / 255) as u8;
            Some(Color32::from_rgba_unmultiplied(r, g, b, scaled))
        }
        _ => None,
    }
}

#[cfg(test)]
mod inspector_tests {
    use super::*;

    #[test]
    fn inactive_inspector_tabs_and_actions_have_rounded_outlines_in_each_theme() {
        for theme in [Theme::Light, Theme::Dark, Theme::Oled, Theme::Midnight] {
            let ctx = egui::Context::default();
            apply_studio_style(
                &ctx,
                &Appearance {
                    theme,
                    button_style: ButtonStyle::Minimal,
                    ..Appearance::default()
                },
            );
            let mut buttons = [Rect::NOTHING; 2];
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                style_inspector_controls(ui.style_mut());
                buttons[0] = ui.add(inspector_choice("Styles", false)).rect;
                buttons[1] = ui.button("Export styles…").rect;
            });
            output.textures_delta.clear();
            for button in buttons {
                assert!(
                    output.shapes.iter().any(|item| {
                        matches!(&item.shape, egui::Shape::Rect(shape)
                        if shape.rect == button && shape.stroke.width > 0.0
                            && shape.corner_radius.nw >= 7 && shape.fill != Color32::TRANSPARENT)
                    }),
                    "Missing inspector button frame in {theme:?}"
                );
            }
        }
    }
}
