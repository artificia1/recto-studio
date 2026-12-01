use crate::canvas::{element_is_selectable, element_is_visible, element_z_index, page_offset_mm};
use recto_core::model::types::{CanvasElement, DocumentSettings, Layer, Spread};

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
    SnapTargets::new(spread, settings, &[], selected_ids).snap(bounds_mm, tolerance_mm)
}

pub(crate) struct SnapTargets {
    x: Vec<SnapTarget>,
    y: Vec<SnapTarget>,
}

struct SnapTarget {
    coord: f64,
    order: usize,
    label: String,
}

fn sorted_targets(targets: Vec<(f64, String)>) -> Vec<SnapTarget> {
    let mut sorted: Vec<_> = targets
        .into_iter()
        .enumerate()
        .filter(|(_, (coord, _))| coord.is_finite())
        .map(|(order, (coord, label))| SnapTarget {
            coord,
            order,
            label,
        })
        .collect();
    // Stable sorting keeps the original guide priority at coincident coordinates.
    sorted.sort_by(|a, b| a.coord.partial_cmp(&b.coord).expect("finite coordinates"));
    sorted.dedup_by(|a, b| a.coord == b.coord);
    sorted
}

fn nearest_target(targets: &[SnapTarget], position: f64) -> Option<&SnapTarget> {
    if !position.is_finite() {
        return None;
    }
    let after = targets.partition_point(|target| target.coord < position);
    after
        .checked_sub(1)
        .and_then(|index| targets.get(index))
        .into_iter()
        .chain(targets.get(after))
        .min_by(|a, b| {
            (a.coord - position)
                .abs()
                .total_cmp(&(b.coord - position).abs())
                .then_with(|| a.order.cmp(&b.order))
        })
}

fn snap_axis(
    targets: &[SnapTarget],
    start: f64,
    span: f64,
    tolerance: f64,
    vertical: bool,
) -> (f64, Option<SnapGuide>) {
    let anchors = [0.0, span * 0.5, span];
    let best = anchors
        .into_iter()
        .filter_map(|anchor| {
            let position = start + anchor;
            let target = nearest_target(targets, position)?;
            let delta = target.coord - position;
            (delta.abs() <= tolerance).then_some((delta, target))
        })
        .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
    let Some((delta, target)) = best else {
        return (start, None);
    };
    let snapped = start + delta;
    let guide = anchors
        .into_iter()
        .map(|anchor| snapped + anchor)
        .find(|coord| {
            nearest_target(targets, *coord).is_some_and(|near| (near.coord - coord).abs() < 1e-3)
        })
        .map(|coord_mm| SnapGuide {
            vertical,
            coord_mm,
            label: target.label.clone(),
        });
    (snapped, guide)
}

impl SnapTargets {
    pub(crate) fn new(
        spread: &Spread,
        settings: &DocumentSettings,
        layers: &[Layer],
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
            if selected_ids.iter().any(|id| id == el.id()) || !element_is_visible(el, layers) {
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
            x: sorted_targets(x_targets),
            y: sorted_targets(y_targets),
        }
    }

    pub(crate) fn snap(&self, bounds_mm: [f64; 4], tolerance_mm: f64) -> SnapResult {
        let [raw_x_mm, raw_y_mm, width_mm, height_mm] = bounds_mm;
        let (x_mm, x_guide) = snap_axis(&self.x, raw_x_mm, width_mm, tolerance_mm, true);
        let (y_mm, y_guide) = snap_axis(&self.y, raw_y_mm, height_mm, tolerance_mm, false);
        let guides = x_guide.into_iter().chain(y_guide).collect();
        SnapResult { x_mm, y_mm, guides }
    }
}

pub fn hit_test_element(
    spread: &Spread,
    page_width_mm: f64,
    x_mm: f64,
    y_mm: f64,
) -> Option<&CanvasElement> {
    hit_test_selectable_element(spread, &[], page_width_mm, x_mm, y_mm)
}

pub(crate) fn hit_test_selectable_element<'a>(
    spread: &'a Spread,
    layers: &[Layer],
    page_width_mm: f64,
    x_mm: f64,
    y_mm: f64,
) -> Option<&'a CanvasElement> {
    spread
        .elements
        .iter()
        .filter(|element| {
            let x = x_mm - page_offset_mm(spread, page_width_mm, element.page_id());
            x >= element.x()
                && x <= element.x() + element.width().max(1.0)
                && y_mm >= element.y()
                && y_mm <= element.y() + element.height().max(1.0)
                && element_is_selectable(element, layers)
        })
        .max_by_key(|element| element_z_index(element))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_snapping_keeps_linear_scan_priority() {
        let source = [
            (12.0, "first"),
            (8.0, "second"),
            (12.0, "duplicate"),
            (0.0, "trim"),
        ];
        let targets = sorted_targets(source.map(|(coord, label)| (coord, label.into())).to_vec());
        for step in -20..=80 {
            let start = f64::from(step) / 4.0;
            let span = 4.0;
            let tolerance = 2.0;
            let mut expected: Option<(f64, &str)> = None;
            for anchor in [0.0, 2.0, span] {
                for (coord, label) in source {
                    let delta = coord - (start + anchor);
                    if delta.abs() <= tolerance
                        && expected.is_none_or(|(best, _)| delta.abs() < best.abs())
                    {
                        expected = Some((delta, label));
                    }
                }
            }
            let (actual, guide) = snap_axis(&targets, start, span, tolerance, true);
            assert_eq!(actual, start + expected.map_or(0.0, |(delta, _)| delta));
            assert_eq!(
                guide.as_ref().map(|guide| guide.label.as_str()),
                expected.map(|(_, label)| label)
            );
        }
    }
}
