#[derive(Clone, Copy, Debug)]
pub struct LineCursor {
    pub column: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub padding: f64,
    pub bottom: f64,
    pub width: f64,
    pub gutter: f64,
    pub columns: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub start: f64,
    pub pitch: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Band {
    pub left: f64,
    pub width: f64,
}

pub type Point = (f64, f64);

pub fn flatten_cubic(
    a: Point,
    b: Point,
    c: Point,
    d: Point,
    depth: u8,
    emit: &mut impl FnMut(Point) -> bool,
) -> bool {
    let dx = d.0 - a.0;
    let dy = d.1 - a.1;
    let length = dx.hypot(dy);
    let distance = |p: Point| {
        if length == 0.0 {
            (p.0 - a.0).hypot(p.1 - a.1)
        } else {
            (dy * p.0 - dx * p.1 + d.0 * a.1 - d.1 * a.0).abs() / length
        }
    };
    if depth == 9 || (distance(b) <= 0.05 && distance(c) <= 0.05) {
        return emit(d);
    }
    let mid = |p: Point, q: Point| ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
    let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    let centre = mid(abc, bcd);
    flatten_cubic(a, ab, abc, centre, depth + 1, emit)
        && flatten_cubic(centre, bcd, cd, d, depth + 1, emit)
}

pub fn place_line(
    cursor: &mut LineCursor,
    frame: Frame,
    height: f64,
    grid: Grid,
    mut free_band: impl FnMut(f64, f64, f64, f64) -> Band,
) -> Option<(f64, f64)> {
    for _ in 0..4096 {
        if grid.pitch > 0.0 {
            cursor.y = grid.start - frame.y
                + ((frame.y + cursor.y - grid.start) / grid.pitch - 0.00001)
                    .ceil()
                    .max(0.0)
                    * grid.pitch;
        }
        if cursor.y + height > frame.bottom + 0.0001 {
            cursor.column += 1.0;
            cursor.y = frame.padding;
        }
        if cursor.column >= frame.columns || cursor.y + height > frame.bottom + 0.0001 {
            return None;
        }
        let left = frame.x + frame.padding + cursor.column * (frame.width + frame.gutter);
        let band = free_band(left, frame.width, frame.y + cursor.y, height);
        if band.width > 1.0 {
            return Some((band.left - left, band.width));
        }
        cursor.y += height;
    }
    None
}
