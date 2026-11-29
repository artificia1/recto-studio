use serde::{Deserialize, Serialize};

use recto_core::model::types::{BezierNode, CanvasElement, ImageElement, Point, TextElement};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ImageFitTransform {
    pub draw_x: f64,
    pub draw_y: f64,
    pub draw_w: f64,
    pub draw_h: f64,
    pub scale_x: f64,
    pub scale_y: f64,
}

pub fn calculate_image_fitting(
    frame: [f64; 4],
    img_size: [f64; 2],
    fit_mode: &str,
    focal_point: Option<&Point>,
) -> ImageFitTransform {
    let [frame_x, frame_y, frame_w, frame_h] = frame;
    let [img_w, img_h] = img_size;
    if img_w <= 0.0 || img_h <= 0.0 || frame_w <= 0.0 || frame_h <= 0.0 {
        return ImageFitTransform {
            draw_x: frame_x,
            draw_y: frame_y,
            draw_w: frame_w,
            draw_h: frame_h,
            scale_x: 1.0,
            scale_y: 1.0,
        };
    }

    match fit_mode {
        "fill" => {
            let scale = (frame_w / img_w).max(frame_h / img_h);
            let draw_w = img_w * scale;
            let draw_h = img_h * scale;
            let fx = focal_point
                .map(|p| p.x)
                .filter(|v| v.is_finite())
                .unwrap_or(0.5)
                .clamp(0.0, 1.0);
            let fy = focal_point
                .map(|p| p.y)
                .filter(|v| v.is_finite())
                .unwrap_or(0.5)
                .clamp(0.0, 1.0);
            let draw_x = frame_x + (frame_w / 2.0 - draw_w * fx).min(0.0).max(frame_w - draw_w);
            let draw_y = frame_y + (frame_h / 2.0 - draw_h * fy).min(0.0).max(frame_h - draw_h);
            ImageFitTransform {
                draw_x,
                draw_y,
                draw_w,
                draw_h,
                scale_x: scale,
                scale_y: scale,
            }
        }
        "fit" | "frameToContent" => {
            let scale = (frame_w / img_w).min(frame_h / img_h);
            let draw_w = img_w * scale;
            let draw_h = img_h * scale;
            ImageFitTransform {
                draw_x: frame_x + (frame_w - draw_w) / 2.0,
                draw_y: frame_y + (frame_h - draw_h) / 2.0,
                draw_w,
                draw_h,
                scale_x: scale,
                scale_y: scale,
            }
        }
        "contentToFrame" | "stretch" => ImageFitTransform {
            draw_x: frame_x,
            draw_y: frame_y,
            draw_w: frame_w,
            draw_h: frame_h,
            scale_x: frame_w / img_w,
            scale_y: frame_h / img_h,
        },
        "center" => ImageFitTransform {
            draw_x: frame_x + (frame_w - img_w) / 2.0,
            draw_y: frame_y + (frame_h - img_h) / 2.0,
            draw_w: img_w,
            draw_h: img_h,
            scale_x: 1.0,
            scale_y: 1.0,
        },
        _ => ImageFitTransform {
            draw_x: frame_x,
            draw_y: frame_y,
            draw_w: frame_w,
            draw_h: frame_h,
            scale_x: 1.0,
            scale_y: 1.0,
        },
    }
}

#[derive(Debug, Clone)]
pub struct Polygon {
    pub points: Vec<Point>,
    pub min_y: f64,
    pub max_y: f64,
    pub closed: bool,
}

#[derive(Debug, Clone)]
pub struct WrapObstacle {
    pub polygons: Vec<Polygon>,
    pub gap: f64,
}

fn mid(a: &Point, b: &Point) -> Point {
    Point {
        x: (a.x + b.x) / 2.0,
        y: (a.y + b.y) / 2.0,
    }
}

fn rectangle(x: f64, y: f64, w: f64, h: f64) -> Vec<Point> {
    vec![
        Point { x, y },
        Point { x: x + w, y },
        Point { x: x + w, y: y + h },
        Point { x, y: y + h },
    ]
}

fn rotate(pt: Point, cx: f64, cy: f64, angle: f64) -> Point {
    let cos = angle.cos();
    let sin = angle.sin();
    let x = pt.x - cx;
    let y = pt.y - cy;
    Point {
        x: cx + x * cos - y * sin,
        y: cy + x * sin + y * cos,
    }
}

fn flatten_cubic(a: &Point, b: &Point, c: &Point, d: &Point, depth: u8, out: &mut Vec<Point>) {
    let dx = d.x - a.x;
    let dy = d.y - a.y;
    let len = dx.hypot(dy);
    let dist = |p: &Point| {
        if len > 0.0 {
            (dy * p.x - dx * p.y + d.x * a.y - d.y * a.x).abs() / len
        } else {
            (p.x - a.x).hypot(p.y - a.y)
        }
    };
    if depth == 9 || (dist(b) <= 0.05 && dist(c) <= 0.05) {
        out.push(d.clone());
        return;
    }
    let ab = mid(a, b);
    let bc = mid(b, c);
    let cd = mid(c, d);
    let abc = mid(&ab, &bc);
    let bcd = mid(&bc, &cd);
    let center = mid(&abc, &bcd);
    flatten_cubic(a, &ab, &abc, &center, depth + 1, out);
    flatten_cubic(&center, &bcd, &cd, d, depth + 1, out);
}

pub fn flattened_path(nodes: &[BezierNode], closed: bool) -> Vec<Point> {
    if nodes.is_empty() {
        return Vec::new();
    }
    let mut result = vec![Point {
        x: nodes[0].x,
        y: nodes[0].y,
    }];
    let count = nodes.len() + usize::from(closed);
    for idx in 1..count {
        let a = &nodes[(idx - 1) % nodes.len()];
        let d = &nodes[idx % nodes.len()];
        let p_a = Point { x: a.x, y: a.y };
        let p_b = Point {
            x: a.x + a.handle_out.as_ref().map_or(0.0, |h| h.x),
            y: a.y + a.handle_out.as_ref().map_or(0.0, |h| h.y),
        };
        let p_c = Point {
            x: d.x + d.handle_in.as_ref().map_or(0.0, |h| h.x),
            y: d.y + d.handle_in.as_ref().map_or(0.0, |h| h.y),
        };
        let p_d = Point { x: d.x, y: d.y };
        flatten_cubic(&p_a, &p_b, &p_c, &p_d, 0, &mut result);
        if result.len() > 8192 {
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for n in nodes {
                for p in [
                    Point { x: n.x, y: n.y },
                    Point {
                        x: n.x + n.handle_in.as_ref().map_or(0.0, |h| h.x),
                        y: n.y + n.handle_in.as_ref().map_or(0.0, |h| h.y),
                    },
                    Point {
                        x: n.x + n.handle_out.as_ref().map_or(0.0, |h| h.x),
                        y: n.y + n.handle_out.as_ref().map_or(0.0, |h| h.y),
                    },
                ] {
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    min_y = min_y.min(p.y);
                    max_y = max_y.max(p.y);
                }
            }
            return rectangle(min_x, min_y, max_x - min_x, max_y - min_y);
        }
    }
    result
}

fn image_alpha_contour_paths(img: &ImageElement) -> Vec<Vec<Point>> {
    let Some(contour) = img.alpha_contour.as_ref().filter(|c| !c.is_empty()) else {
        return vec![rectangle(0.0, 0.0, img.width, img.height)];
    };
    let orig_w_mm = img
        .original_width
        .unwrap_or_else(|| img.width * 96.0 / 25.4)
        * 25.4
        / 96.0;
    let orig_h_mm = img
        .original_height
        .unwrap_or_else(|| img.height * 96.0 / 25.4)
        * 25.4
        / 96.0;
    let fit = calculate_image_fitting(
        [0.0, 0.0, img.width, img.height],
        [orig_w_mm, orig_h_mm],
        &img.fit_mode,
        img.focal_point.as_ref(),
    );
    let total = contour.len() as f64;
    let mut paths = Vec::new();
    for (idx, row) in contour.iter().enumerate() {
        if row.min_x > row.max_x {
            continue;
        }
        let left = (fit.draw_x + row.min_x * fit.draw_w).max(0.0);
        let right = (fit.draw_x + row.max_x * fit.draw_w).min(img.width);
        let top = (fit.draw_y + (idx as f64 / total) * fit.draw_h).max(0.0);
        let bottom = (fit.draw_y + ((idx + 1) as f64 / total) * fit.draw_h).min(img.height);
        if right > left && bottom > top {
            paths.push(rectangle(left, top, right - left, bottom - top));
        }
    }
    paths
}

struct ElementWrapInfo<'a> {
    pasteboard: bool,
    text_wrap: Option<&'a recto_core::model::types::TextWrapSettings>,
    bounds: (f64, f64, f64, f64, f64),
}

fn element_wrap_info(el: &CanvasElement) -> ElementWrapInfo<'_> {
    match el {
        CanvasElement::Text(e) => ElementWrapInfo {
            pasteboard: e.pasteboard.unwrap_or(false),
            text_wrap: e.text_wrap.as_ref(),
            bounds: (e.x, e.y, e.width, e.height, e.rotation),
        },
        CanvasElement::Image(e) => ElementWrapInfo {
            pasteboard: e.pasteboard.unwrap_or(false),
            text_wrap: e.text_wrap.as_ref(),
            bounds: (e.x, e.y, e.width, e.height, e.rotation),
        },
        CanvasElement::Shape(e) => ElementWrapInfo {
            pasteboard: e.pasteboard.unwrap_or(false),
            text_wrap: e.text_wrap.as_ref(),
            bounds: (e.x, e.y, e.width, e.height, e.rotation),
        },
        CanvasElement::Table(e) => ElementWrapInfo {
            pasteboard: e.pasteboard.unwrap_or(false),
            text_wrap: e.text_wrap.as_ref(),
            bounds: (e.x, e.y, e.width, e.height, e.rotation),
        },
        CanvasElement::Path(e) => ElementWrapInfo {
            pasteboard: e.pasteboard.unwrap_or(false),
            text_wrap: e.text_wrap.as_ref(),
            bounds: (e.x, e.y, e.width, e.height, e.rotation),
        },
    }
}

pub fn prepare_wrap_obstacles(
    elements: &[CanvasElement],
    frame: &TextElement,
) -> Vec<WrapObstacle> {
    let frame_angle = (-frame.rotation).to_radians();
    let frame_cx = frame.x + frame.width / 2.0;
    let frame_cy = frame.y + frame.height / 2.0;

    elements
        .iter()
        .filter(|el| el.id() != frame.id && el.page_id() == frame.page_id)
        .filter_map(|el| {
            let info = element_wrap_info(el);
            if info.pasteboard {
                return None;
            }
            let wrap = info.text_wrap?;
            let (ex, ey, ew, eh, erot) = info.bounds;
            if wrap.mode == "none" {
                return None;
            }
            let mut gap = if wrap.standoff_mm.is_finite() {
                wrap.standoff_mm.max(0.0)
            } else {
                3.0
            };
            let mut closed = true;
            let paths = match el {
                CanvasElement::Path(p) if wrap.mode == "contour" && !p.nodes.is_empty() => {
                    closed = p.closed;
                    gap += p.stroke_width_mm / 2.0 + 0.05;
                    vec![flattened_path(&p.nodes, p.closed)]
                }
                CanvasElement::Shape(s) if wrap.mode == "contour" && s.shape_kind == "ellipse" => {
                    gap += 0.02;
                    let ellipse: Vec<Point> = (0..128)
                        .map(|i| {
                            let theta = (i as f64 / 128.0) * std::f64::consts::TAU;
                            Point {
                                x: s.width / 2.0 + theta.cos() * s.width / 2.0,
                                y: s.height / 2.0 + theta.sin() * s.height / 2.0,
                            }
                        })
                        .collect();
                    vec![ellipse]
                }
                CanvasElement::Image(img)
                    if wrap.mode == "contour"
                        && img.alpha_contour.as_ref().is_some_and(|c| !c.is_empty()) =>
                {
                    image_alpha_contour_paths(img)
                }
                _ => vec![rectangle(0.0, 0.0, ew, eh)],
            };

            let angle = erot.to_radians();
            let ecx = ex + ew / 2.0;
            let ecy = ey + eh / 2.0;
            let polygons = paths
                .into_iter()
                .filter(|pts| pts.len() > 1)
                .map(|pts| {
                    let transformed: Vec<Point> = pts
                        .into_iter()
                        .map(|pt| {
                            let world = rotate(
                                Point {
                                    x: ex + pt.x,
                                    y: ey + pt.y,
                                },
                                ecx,
                                ecy,
                                angle,
                            );
                            rotate(world, frame_cx, frame_cy, frame_angle)
                        })
                        .collect();
                    let min_y = transformed
                        .iter()
                        .map(|p| p.y)
                        .fold(f64::INFINITY, f64::min);
                    let max_y = transformed
                        .iter()
                        .map(|p| p.y)
                        .fold(f64::NEG_INFINITY, f64::max);
                    Polygon {
                        points: transformed,
                        min_y,
                        max_y,
                        closed,
                    }
                })
                .collect();

            Some(WrapObstacle { polygons, gap })
        })
        .collect()
}

fn band_bounds(polygon: &Polygon, top: f64, bottom: f64) -> Option<(f64, f64)> {
    if polygon.max_y < top || polygon.min_y > bottom {
        return None;
    }
    let mut left = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    for p in &polygon.points {
        if p.y >= top && p.y <= bottom {
            left = left.min(p.x);
            right = right.max(p.x);
        }
    }
    let count = polygon.points.len() + usize::from(polygon.closed);
    for i in 1..count {
        let a = &polygon.points[(i - 1) % polygon.points.len()];
        let b = &polygon.points[i % polygon.points.len()];
        if (a.y - b.y).abs() < f64::EPSILON {
            continue;
        }
        let min_ey = a.y.min(b.y);
        let max_ey = a.y.max(b.y);
        for y in [top, bottom] {
            if y >= min_ey && y <= max_ey {
                let x = a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y);
                left = left.min(x);
                right = right.max(x);
            }
        }
    }
    (left <= right).then_some((left, right))
}

#[derive(Debug, Clone, Copy)]
pub struct AvailableInterval {
    pub left: f64,
    pub width: f64,
}

pub fn available_text_interval(
    obstacles: &[WrapObstacle],
    left: f64,
    width: f64,
    top: f64,
    height: f64,
) -> AvailableInterval {
    let mut intervals: Vec<(f64, f64)> = Vec::new();
    for ob in obstacles {
        for poly in &ob.polygons {
            if let Some((b0, b1)) = band_bounds(poly, top - ob.gap, top + height + ob.gap) {
                let a = left.max(b0 - ob.gap);
                let b = (left + width).min(b1 + ob.gap);
                if b > a {
                    intervals.push((a, b));
                }
            }
        }
    }
    intervals.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.total_cmp(&y.1)));

    let mut cursor = left;
    let end = left + width;
    let mut best_left = left;
    let mut best_width = 0.0_f64;

    for (a, b) in intervals {
        if a > cursor && (a - cursor) > best_width {
            best_left = cursor;
            best_width = a - cursor;
        }
        cursor = cursor.max(b);
    }
    if end > cursor && (end - cursor) > best_width {
        best_left = cursor;
        best_width = end - cursor;
    }

    AvailableInterval {
        left: best_left,
        width: best_width,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recto_core::model::types::{ShapeElement, TextWrapSettings};

    #[test]
    fn computes_wrap_intervals_around_contour_and_box_obstacles() {
        let frame = TextElement {
            id: "t1".into(),
            page_id: "p1".into(),
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 100.0,
            ..Default::default()
        };

        let shape = ShapeElement {
            id: "s1".into(),
            page_id: "p1".into(),
            x: 10.0,
            y: 30.0,
            width: 30.0,
            height: 30.0,
            opacity: 1.0,
            shape_kind: "ellipse".into(),
            fill_color: "#cccccc".into(),
            text_wrap: Some(TextWrapSettings {
                mode: "contour".into(),
                standoff_mm: 2.0,
            }),
            ..Default::default()
        };

        let obs = prepare_wrap_obstacles(&[CanvasElement::from(shape)], &frame);
        let free = available_text_interval(&obs, 12.0, 96.0, 42.0, 5.0);
        assert!(
            free.left >= 40.0,
            "expected free space to the right of obstacle: {free:?}"
        );
        assert!(free.width > 50.0);
    }
}
