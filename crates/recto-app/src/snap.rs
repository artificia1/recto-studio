use crate::canvas::page_offset_mm;
use recto_core::model::types::{CanvasElement, DocumentSettings, Spread};

#[derive(Debug, Clone, PartialEq)]
pub struct SnapGuide {
    pub vertical: bool,
    pub coord_mm: f64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapResult {
    pub x_mm: f64,
    pub y_mm: f64,
    pub guides: Vec<SnapGuide>,
}

pub fn snap_move_bounds(
    spread: &Spread,
    settings: &DocumentSettings,
    selected_ids: &[String],
    bounds_mm: [f64; 4],
    tolerance_mm: f64,
) -> SnapResult {
    SnapTargets::new(spread, settings, selected_ids).snap(bounds_mm, tolerance_mm)
}

pub(crate) struct SnapTargets {
    x: Vec<(f64, String)>,
    y: Vec<(f64, String)>,
}

impl SnapTargets {
    pub(crate) fn new(
        spread: &Spread,
        settings: &DocumentSettings,
        selected_ids: &[String],
    ) -> Self {
        let mut x_targets: Vec<(f64, String)> = Vec::new();
        let mut y_targets: Vec<(f64, String)> = Vec::new();

        for (pi, page) in spread.pages.iter().enumerate() {
            let px0 = pi as f64 * settings.width_mm;
            let px1 = px0 + settings.width_mm;
            let left_m = if settings.facing_pages && page.side == "left" {
                settings.margins.outside_mm
            } else {
                settings.margins.inside_mm
            };
            let right_m = if settings.facing_pages && page.side == "left" {
                settings.margins.inside_mm
            } else {
                settings.margins.outside_mm
            };
            x_targets.push((px0, format!("Page {} Left", page.page_number)));
            x_targets.push((
                px0 + settings.width_mm * 0.5,
                format!("Page {} Center", page.page_number),
            ));
            x_targets.push((px1, format!("Page {} Right", page.page_number)));
            x_targets.push((px0 + left_m, format!("Page {} Margin L", page.page_number)));
            x_targets.push((px1 - right_m, format!("Page {} Margin R", page.page_number)));

            y_targets.push((0.0, "Top Trim".into()));
            y_targets.push((settings.margins.top_mm, "Top Margin".into()));
            y_targets.push((settings.height_mm * 0.5, "Vertical Center".into()));
            y_targets.push((
                settings.height_mm - settings.margins.bottom_mm,
                "Bottom Margin".into(),
            ));
            y_targets.push((settings.height_mm, "Bottom Trim".into()));

            if settings.column_count > 1 {
                let content_w = (px1 - right_m) - (px0 + left_m);
                let gutter = settings.column_gutter_mm;
                let col_w = (content_w - gutter * (settings.column_count as f64 - 1.0))
                    / settings.column_count as f64;
                for c in 1..settings.column_count {
                    let cx = px0 + left_m + c as f64 * (col_w + gutter) - gutter;
                    x_targets.push((cx, format!("Col {c}")));
                    x_targets.push((cx + gutter, format!("Col {}", c + 1)));
                }
            }
        }

        for el in &spread.elements {
            if selected_ids.iter().any(|id| id == el.id()) {
                continue;
            }
            let ex = el.x() + page_offset_mm(spread, settings.width_mm, el.page_id());
            let ey = el.y();
            let ew = el.width();
            let eh = el.height();
            let tag = el.element_type();
            x_targets.push((ex, format!("{tag} L")));
            x_targets.push((ex + ew * 0.5, format!("{tag} C")));
            x_targets.push((ex + ew, format!("{tag} R")));
            y_targets.push((ey, format!("{tag} T")));
            y_targets.push((ey + eh * 0.5, format!("{tag} M")));
            y_targets.push((ey + eh, format!("{tag} B")));
        }

        Self {
            x: x_targets,
            y: y_targets,
        }
    }

    pub(crate) fn snap(&self, bounds_mm: [f64; 4], tolerance_mm: f64) -> SnapResult {
        let [raw_x_mm, raw_y_mm, width_mm, height_mm] = bounds_mm;
        let x_targets = &self.x;
        let y_targets = &self.y;
        let x_anchors = [0.0, width_mm * 0.5, width_mm];
        let y_anchors = [0.0, height_mm * 0.5, height_mm];

        let mut best_dx: Option<(f64, f64, String)> = None;
        for anchor in x_anchors {
            let pos = raw_x_mm + anchor;
            for (tx, label) in x_targets {
                let dist = (tx - pos).abs();
                if dist <= tolerance_mm && best_dx.as_ref().is_none_or(|(d, _, _)| dist < *d) {
                    best_dx = Some((dist, *tx - pos, label.clone()));
                }
            }
        }

        let mut best_dy: Option<(f64, f64, String)> = None;
        for anchor in y_anchors {
            let pos = raw_y_mm + anchor;
            for (ty, label) in y_targets {
                let dist = (ty - pos).abs();
                if dist <= tolerance_mm && best_dy.as_ref().is_none_or(|(d, _, _)| dist < *d) {
                    best_dy = Some((dist, *ty - pos, label.clone()));
                }
            }
        }

        let mut guides = Vec::new();
        let x_mm = if let Some((_, dx, label)) = best_dx {
            let snapped = raw_x_mm + dx;
            for anchor in x_anchors {
                if x_targets
                    .iter()
                    .any(|(tx, _)| (*tx - (snapped + anchor)).abs() < 1e-3)
                {
                    guides.push(SnapGuide {
                        vertical: true,
                        coord_mm: snapped + anchor,
                        label: label.clone(),
                    });
                    break;
                }
            }
            snapped
        } else {
            raw_x_mm
        };

        let y_mm = if let Some((_, dy, label)) = best_dy {
            let snapped = raw_y_mm + dy;
            for anchor in y_anchors {
                if y_targets
                    .iter()
                    .any(|(ty, _)| (*ty - (snapped + anchor)).abs() < 1e-3)
                {
                    guides.push(SnapGuide {
                        vertical: false,
                        coord_mm: snapped + anchor,
                        label: label.clone(),
                    });
                    break;
                }
            }
            snapped
        } else {
            raw_y_mm
        };

        SnapResult { x_mm, y_mm, guides }
    }
}

pub fn hit_test_element(
    spread: &Spread,
    page_width_mm: f64,
    x_mm: f64,
    y_mm: f64,
) -> Option<&CanvasElement> {
    spread
        .elements
        .iter()
        .filter(|element| {
            let x = x_mm - page_offset_mm(spread, page_width_mm, element.page_id());
            x >= element.x()
                && x <= element.x() + element.width().max(1.0)
                && y_mm >= element.y()
                && y_mm <= element.y() + element.height().max(1.0)
        })
        .max_by_key(|element| match element {
            CanvasElement::Text(e) => e.z_index,
            CanvasElement::Image(e) => e.z_index,
            CanvasElement::Shape(e) => e.z_index,
            CanvasElement::Table(e) => e.z_index,
            CanvasElement::Path(e) => e.z_index,
        })
}
