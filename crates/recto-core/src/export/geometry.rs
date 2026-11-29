use crate::model::units::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfPageGeometry {
    pub trim_width_mm: f64,
    pub trim_height_mm: f64,
    pub bleed_mm: f64,
    pub slug_mm: f64,

    pub total_width_mm: f64,
    pub total_height_mm: f64,
    pub total_width_pt: f64,
    pub total_height_pt: f64,

    pub media_box: [f64; 4],
    pub bleed_box: [f64; 4],
    pub trim_box: [f64; 4],
}

impl PdfPageGeometry {
    pub fn new(
        width_mm: f64,
        height_mm: f64,
        include_bleed: bool,
        bleed_mm: f64,
        include_marks: bool,
    ) -> Self {
        let actual_bleed_mm = if include_bleed { bleed_mm } else { 0.0 };
        let slug_mm = if include_marks { 14.0 } else { 0.0 };

        let total_width_mm = width_mm + (actual_bleed_mm * 2.0) + (slug_mm * 2.0);
        let total_height_mm = height_mm + (actual_bleed_mm * 2.0) + (slug_mm * 2.0);

        let total_width_pt = mm_to_pt(total_width_mm);
        let total_height_pt = mm_to_pt(total_height_mm);

        let slug_pt = mm_to_pt(slug_mm);
        let bleed_pt = mm_to_pt(actual_bleed_mm);

        let media_box = [0.0, 0.0, total_width_pt, total_height_pt];
        let bleed_box = [
            slug_pt,
            slug_pt,
            total_width_pt - slug_pt,
            total_height_pt - slug_pt,
        ];
        let trim_box = [
            slug_pt + bleed_pt,
            slug_pt + bleed_pt,
            total_width_pt - slug_pt - bleed_pt,
            total_height_pt - slug_pt - bleed_pt,
        ];

        PdfPageGeometry {
            trim_width_mm: width_mm,
            trim_height_mm: height_mm,
            bleed_mm: actual_bleed_mm,
            slug_mm,
            total_width_mm,
            total_height_mm,
            total_width_pt,
            total_height_pt,
            media_box,
            bleed_box,
            trim_box,
        }
    }
}
