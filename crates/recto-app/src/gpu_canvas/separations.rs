use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Plate {
    #[default]
    All,
    Cyan,
    Magenta,
    Yellow,
    Black,
    Spot,
}

impl Plate {
    pub(crate) fn is_process(self) -> bool {
        !matches!(self, Self::All | Self::Spot)
    }

    // Replicate the web editor's RGB preview on the proof worker. This is a
    // visual simulation only. It never alters the print data or ICC conversion.
    pub(super) fn tint(self, pixels: &mut [u8]) {
        if !self.is_process() {
            return;
        }
        for px in pixels.as_chunks_mut::<4>().0 {
            let peak = px[0].max(px[1]).max(px[2]);
            let ink = |i: usize| {
                if peak == 0 {
                    0.
                } else {
                    1. - f32::from(px[i]) / f32::from(peak)
                }
            };
            let tint = |v: f32| (255. * (1. - v)).round() as u8;
            let rgb = match self {
                Self::Cyan => [tint(ink(0)), tint(ink(0) * 0.35), 255],
                Self::Magenta => [255, tint(ink(1)), tint(ink(1) * 0.45)],
                Self::Yellow => [255, 255, tint(ink(2))],
                Self::Black => [peak; 3],
                _ => unreachable!(),
            };
            px[..3].copy_from_slice(&rgb);
        }
    }
}

pub(super) fn paint_overlay(
    p: &Painter,
    session: &StudioSession,
    spread: &Spread,
    pos: &dyn Fn(f64, f64) -> Pos2,
) {
    let settings = &session.state.settings;
    let limit = settings
        .color_management
        .as_ref()
        .map_or(300, |c| c.tac_limit as u32);
    let spot = session.preview_plate == Plate::Spot;
    if spot {
        let rect = Rect::from_min_max(
            pos(0., 0.),
            pos(
                settings.width_mm * spread.pages.len() as f64,
                settings.height_mm,
            ),
        );
        p.rect_filled(rect, 0, Color32::from_white_alpha(236));
    }
    for element in &spread.elements {
        if !element_is_visible(element, &session.state.layers) {
            continue;
        }
        let (name, colors): (_, &[&str]) = match element {
            CanvasElement::Text(t) => (
                &t.spot_color,
                &[&t.color, &t.background_color, &t.border_color],
            ),
            CanvasElement::Image(t) => (&t.spot_color, &[&t.border_color]),
            CanvasElement::Shape(t) => (&t.spot_color, &[&t.fill_color, &t.stroke_color]),
            CanvasElement::Table(t) => (&t.spot_color, &[&t.border_color]),
            CanvasElement::Path(t) => (&t.spot_color, &[&t.fill_color, &t.stroke_color]),
        };
        let x = element.x() + page_offset_mm(spread, settings.width_mm, element.page_id());
        let y = element.y();
        let rect = Rect::from_min_max(pos(x, y), pos(x + element.width(), y + element.height()));
        if !rect.intersects(p.clip_rect()) {
            continue;
        }
        if let Some(name) = name.as_deref().filter(|s| spot && !s.is_empty()) {
            p.rect_filled(rect, 0, Color32::from_rgb(30, 27, 75));
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                name,
                FontId::proportional(12.),
                Color32::WHITE,
            );
        }
        if session.tac_overlay {
            let tac = colors
                .iter()
                .map(|c| recto_core::preflight::calculate_tac_percentage(Some(c)))
                .max()
                .unwrap_or(0);
            if tac > limit {
                p.rect_filled(rect, 0, Color32::from_rgba_unmultiplied(245, 55, 63, 85));
                p.rect_stroke(rect, 0, Stroke::new(2., Color32::RED), StrokeKind::Inside);
                p.text(
                    rect.left_top(),
                    Align2::LEFT_TOP,
                    format!("TAC {tac}%"),
                    FontId::proportional(12.),
                    Color32::DARK_RED,
                );
            }
        }
    }
}

#[test]
fn process_preview_preserves_alpha_and_isolates_black() {
    let mut pixels = [0, 0, 0, 180, 0, 255, 255, 255];
    Plate::Cyan.tint(&mut pixels);
    assert_eq!(pixels, [255, 255, 255, 180, 0, 166, 255, 255]);
    let mut pixels = [0, 0, 0, 180, 0, 255, 255, 255];
    Plate::Black.tint(&mut pixels);
    assert_eq!(pixels, [0, 0, 0, 180, 255, 255, 255, 255]);
}
