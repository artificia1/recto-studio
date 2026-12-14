use crate::canvas::{
    element_is_selectable, element_is_visible, element_layer_id, element_z_index, page_offset_mm,
};
use recto_core::model::types::{CanvasElement, DocumentSettings, Layer, Spread};
use std::collections::{HashMap, HashSet};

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
    label: SnapLabel,
}

enum SnapLabel {
    Guide(String),
    Frame(&'static str, char),
}

impl From<String> for SnapLabel {
    fn from(value: String) -> Self {
        Self::Guide(value)
    }
}

impl From<&str> for SnapLabel {
    fn from(value: &str) -> Self {
        Self::Guide(value.to_owned())
    }
}

impl SnapLabel {
    fn text(&self) -> String {
        match self {
            Self::Guide(label) => label.clone(),
            Self::Frame(kind, edge) => format!("{kind} {edge}"),
        }
    }
}

impl SnapTarget {
    fn sort(targets: &mut Vec<Self>) {
        targets.sort_unstable_by(|a, b| {
            a.coord
                .partial_cmp(&b.coord)
                .expect("finite coordinates")
                .then_with(|| a.order.cmp(&b.order))
        });
        targets.dedup_by(|a, b| a.coord == b.coord);
    }
}

#[derive(Default)]
struct SnapTargetBuilder {
    targets: Vec<SnapTarget>,
    seen: Option<SnapCoordinates>,
    duplicates: usize,
}

const RECENT_COORDINATE_SLOTS: usize = 1024;

struct SnapCoordinates {
    all: HashSet<u64>,
    recent: [u64; RECENT_COORDINATE_SLOTS],
}

impl SnapCoordinates {
    fn new() -> Self {
        Self {
            all: HashSet::new(),
            recent: [u64::MAX; RECENT_COORDINATE_SLOTS],
        }
    }

    fn insert(&mut self, key: u64) -> bool {
        // Check an exact recent key first. A slot collision falls through to
        // the set, so it cannot hide a new coordinate or change guide priority.
        let mixed = (key ^ (key >> 32)).wrapping_mul(0x9e3779b97f4a7c15);
        let index = (mixed >> (u64::BITS - RECENT_COORDINATE_SLOTS.ilog2())) as usize;
        let slot = &mut self.recent[index];
        if *slot == key {
            return false;
        }
        *slot = key;
        self.all.insert(key)
    }
}

impl SnapTargetBuilder {
    fn new(deduplicate: bool) -> Self {
        Self {
            seen: deduplicate.then(SnapCoordinates::new),
            ..Self::default()
        }
    }

    fn add(&mut self, coord: f64, label: SnapLabel) {
        if !coord.is_finite() {
            return;
        }
        // The first guide at a shared coordinate wins, including ±0. Group
        // repeated page edges and grid-aligned artwork before sorting.
        if let Some(seen) = &mut self.seen {
            let key = if coord == 0.0 { 0 } else { coord.to_bits() };
            if !seen.insert(key) {
                self.duplicates += 1;
                return;
            }
            if seen.all.len() == 2048 && self.duplicates < 256 {
                // Irregular artwork offers little reuse on this axis. Stop
                // hashing and let the final sort handle later duplicates.
                self.seen = None;
            }
        }
        self.targets.push(SnapTarget {
            coord,
            order: self.targets.len(),
            label,
        });
    }

    fn finish(mut self) -> Vec<SnapTarget> {
        SnapTarget::sort(&mut self.targets);
        self.targets
    }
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
            label: target.label.text(),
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
        let many_frames = spread.elements.len() >= 256;
        let mut x_targets = SnapTargetBuilder::new(many_frames);
        let mut y_targets = SnapTargetBuilder::new(many_frames);
        let mut add_x = |coord, label| x_targets.add(coord, label);
        let mut add_y = |coord, label| y_targets.add(coord, label);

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
            add_x(px0, format!("Page {} Left", page.page_number).into());
            add_x(
                px0 + settings.width_mm * 0.5,
                format!("Page {} Center", page.page_number).into(),
            );
            add_x(px1, format!("Page {} Right", page.page_number).into());
            add_x(
                px0 + left_m,
                format!("Page {} Margin L", page.page_number).into(),
            );
            add_x(
                px1 - right_m,
                format!("Page {} Margin R", page.page_number).into(),
            );

            add_y(0.0, "Top Trim".into());
            add_y(settings.margins.top_mm, "Top Margin".into());
            add_y(settings.height_mm * 0.5, "Vertical Center".into());
            add_y(
                settings.height_mm - settings.margins.bottom_mm,
                "Bottom Margin".into(),
            );
            add_y(settings.height_mm, "Bottom Trim".into());

            if settings.column_count > 1 {
                let content_w = (px1 - right_m) - (px0 + left_m);
                let gutter = settings.column_gutter_mm;
                let col_w = (content_w - gutter * (settings.column_count as f64 - 1.0))
                    / settings.column_count as f64;
                for c in 1..settings.column_count {
                    let cx = px0 + left_m + c as f64 * (col_w + gutter) - gutter;
                    add_x(cx, format!("Col {c}").into());
                    add_x(cx + gutter, format!("Col {}", c + 1).into());
                }
            }
        }

        let selection: Option<HashSet<&str>> =
            (selected_ids.len() > 1).then(|| selected_ids.iter().map(String::as_str).collect());
        let selected = |id: &str| {
            selection.as_ref().map_or_else(
                || selected_ids.first().is_some_and(|selected| selected == id),
                |selection| selection.contains(id),
            )
        };
        let layer_visibility = (layers.len() > 4).then(|| {
            let mut visibility = HashMap::with_capacity(layers.len());
            for layer in layers {
                visibility.entry(layer.id.as_str()).or_insert(layer.visible);
            }
            visibility
        });
        let page_indexes = (spread.pages.len() > 4).then(|| {
            let mut indexes = HashMap::with_capacity(spread.pages.len());
            for (index, page) in spread.pages.iter().enumerate() {
                indexes.entry(page.id.as_str()).or_insert(index);
            }
            indexes
        });
        for el in &spread.elements {
            if selected(el.id())
                || !layer_visibility.as_ref().map_or_else(
                    || element_is_visible(el, layers),
                    |visibility| {
                        element_layer_id(el).and_then(|id| visibility.get(id)) != Some(&false)
                    },
                )
            {
                continue;
            }
            let page_offset = page_indexes.as_ref().map_or_else(
                || page_offset_mm(spread, settings.width_mm, el.page_id()),
                |indexes| {
                    indexes.get(el.page_id()).copied().unwrap_or(0) as f64 * settings.width_mm
                },
            );
            let ex = el.x() + page_offset;
            let ey = el.y();
            let ew = el.width();
            let eh = el.height();
            let tag = el.element_type();
            add_x(ex, SnapLabel::Frame(tag, 'L'));
            add_x(ex + ew * 0.5, SnapLabel::Frame(tag, 'C'));
            add_x(ex + ew, SnapLabel::Frame(tag, 'R'));
            add_y(ey, SnapLabel::Frame(tag, 'T'));
            add_y(ey + eh * 0.5, SnapLabel::Frame(tag, 'M'));
            add_y(ey + eh, SnapLabel::Frame(tag, 'B'));
        }

        Self {
            x: x_targets.finish(),
            y: y_targets.finish(),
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
        let mut targets = SnapTargetBuilder::new(true);
        for (coord, label) in source {
            targets.add(coord, label.into());
        }
        let targets = targets.finish();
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

    #[test]
    #[ignore = "profiles construction of snap guides for a dense spread"]
    fn report_dense_snap_guide_build_times() {
        use std::hint::black_box;
        use std::time::Instant;

        for repeat_coordinates in [true, false] {
            let coordinate = |index: usize| {
                if repeat_coordinates {
                    (index % 512) as f64 / 8.0
                } else {
                    index as f64 / 8.0
                }
            };
            let mut times = [Vec::new(), Vec::new()];
            for step in 0..10 {
                for offset in 0..2 {
                    let variant = (step + offset) % 2;
                    let start = Instant::now();
                    let mut builder = SnapTargetBuilder::new(variant != 0);
                    for index in (0..180_000).rev() {
                        builder.add(black_box(coordinate(index)), SnapLabel::Frame("text", 'L'));
                    }
                    let targets = black_box(builder.finish());
                    times[variant].push(start.elapsed().as_secs_f64() * 1000.0);
                    assert_eq!(
                        targets.len(),
                        if repeat_coordinates { 512 } else { 180_000 }
                    );
                }
            }
            for series in &mut times {
                series.sort_by(f64::total_cmp);
            }
            println!("Repeated guides: {repeat_coordinates}, sorting {:.2} ms, deduplicating before sorting {:.2} ms", times[0][5], times[1][5]);
        }
    }

    #[test]
    fn frame_edge_labels_and_selection_exclusions_survive_indexing() {
        use recto_core::model::types::{ProjectState, ShapeElement};

        let state = ProjectState::default();
        let mut spread = state.spreads[0].clone();
        let page_id = spread.pages[0].id.clone();
        spread.elements = [("selected-a", 37.0), ("selected-b", 38.0), ("target", 39.0)]
            .into_iter()
            .map(|(id, x)| {
                CanvasElement::from(ShapeElement {
                    id: id.into(),
                    page_id: page_id.clone(),
                    x,
                    y: 77.0,
                    width: 5.0,
                    height: 5.0,
                    ..Default::default()
                })
            })
            .collect::<Vec<_>>()
            .into();

        let result = snap_move_bounds(
            &spread,
            &state.settings,
            &["selected-a".into(), "selected-b".into()],
            [37.7, 76.6, 30.0, 12.0],
            1.4,
        );
        assert_eq!((result.x_mm, result.y_mm), (39.0, 77.0));
        assert_eq!(result.guides[0].label, "shape L");
        assert_eq!(result.guides[1].label, "shape T");
    }

    #[test]
    fn dense_snap_guides_respect_hidden_layers_and_later_pages() {
        use recto_core::model::types::{default_layers, ProjectState, ShapeElement};

        let state = ProjectState::default();
        let mut spread = state.spreads[0].clone();
        let source_page = spread.pages[0].clone();
        spread.pages = (0..6)
            .map(|index| {
                let mut page = source_page.clone();
                page.id = format!("page-{index}");
                page.page_number = index + 1;
                page
            })
            .collect();
        let template = default_layers().remove(0);
        let layers: Vec<_> = (0..6)
            .map(|index| Layer {
                id: format!("layer-{index}"),
                visible: index != 5,
                ..template.clone()
            })
            .collect();
        spread.elements = (0..300)
            .map(|index| {
                CanvasElement::from(ShapeElement {
                    id: format!("frame-{index}"),
                    page_id: "page-5".into(),
                    layer_id: Some(if index == 0 { "layer-5" } else { "layer-0" }.into()),
                    x: if index == 0 { 88.0 } else { 89.0 },
                    y: 74.0,
                    width: 10.0,
                    height: 10.0,
                    ..Default::default()
                })
            })
            .collect();
        let targets = SnapTargets::new(&spread, &state.settings, &layers, &[]);
        let page_offset = state.settings.width_mm * 5.0;
        let snap = targets.snap([page_offset + 88.1, 74.0, 0.0, 0.0], 0.95);
        assert_eq!(snap.x_mm, page_offset + 89.0);
        assert_eq!(snap.guides[0].label, "shape L");
    }
}
