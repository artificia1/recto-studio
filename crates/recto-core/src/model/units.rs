pub const MM_PER_INCH: f64 = 25.4;
pub const POINTS_PER_INCH: f64 = 72.0;
pub const POINTS_PER_MM: f64 = POINTS_PER_INCH / MM_PER_INCH; // ~2.83464566929
pub const MM_PER_POINT: f64 = MM_PER_INCH / POINTS_PER_INCH; // ~0.35277777777

pub const SCREEN_DPI: f64 = 96.0;
pub const MM_TO_SCREEN_PX: f64 = SCREEN_DPI / MM_PER_INCH; // ~3.7795275591
pub const PRINT_DPI: f64 = 300.0;
pub const MM_TO_PRINT_PX: f64 = PRINT_DPI / MM_PER_INCH; // ~11.811023622

#[inline]
pub fn mm_to_pt(mm: f64) -> f64 {
    mm * POINTS_PER_MM
}

#[inline]
pub fn pt_to_mm(pt: f64) -> f64 {
    pt * MM_PER_POINT
}

#[inline]
pub fn mm_to_px(mm: f64, dpi: f64) -> f64 {
    mm * (dpi / MM_PER_INCH)
}

#[inline]
pub fn px_to_mm(px: f64, dpi: f64) -> f64 {
    px * (MM_PER_INCH / dpi)
}

#[inline]
pub fn mm_to_screen_px(mm: f64, zoom: f64) -> f64 {
    mm * MM_TO_SCREEN_PX * zoom
}

#[inline]
pub fn screen_px_to_mm(px: f64, zoom: f64) -> f64 {
    px / (MM_TO_SCREEN_PX * zoom)
}

#[inline]
pub fn mm_to_print_px(mm: f64) -> f64 {
    mm_to_px(mm, PRINT_DPI)
}

#[inline]
pub fn print_px_to_mm(px: f64) -> f64 {
    px_to_mm(px, PRINT_DPI)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unit_conversions_72dpi() {
        let mm = 25.4;
        let pt = mm_to_pt(mm);
        assert!((pt - 72.0).abs() < 1e-6);
        assert!((pt_to_mm(pt) - 25.4).abs() < 1e-6);
        assert!((mm_to_px(mm, 72.0) - 72.0).abs() < 1e-6);
        assert!((px_to_mm(72.0, 72.0) - 25.4).abs() < 1e-6);
    }

    #[test]
    fn test_unit_conversions_300dpi() {
        let mm = 25.4;
        let px = mm_to_px(mm, 300.0);
        assert!((px - 300.0).abs() < 1e-6);
        assert!((px_to_mm(300.0, 300.0) - 25.4).abs() < 1e-6);
    }

    #[test]
    fn test_screen_conversions_96dpi() {
        let mm = 100.0;
        let px = mm_to_screen_px(mm, 1.0);
        assert!((px - 377.95275591).abs() < 1e-4);
        assert!((screen_px_to_mm(px, 1.0) - 100.0).abs() < 1e-4);
        let zoomed_px = mm_to_screen_px(mm, 2.0);
        assert!((zoomed_px - px * 2.0).abs() < 1e-6);
    }
}
