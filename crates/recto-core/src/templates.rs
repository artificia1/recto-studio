use crate::model::types::{CanvasElement, ImageElement, Page, ShapeElement, Spread, TextElement};

#[derive(Debug, Clone)]
pub struct TemplateInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
}

pub const TEMPLATES: &[TemplateInfo] = &[
    TemplateInfo {
        id: "editorial-feature",
        name: "Editorial Magazine Feature",
        category: "Magazine",
        description: "High-fashion two-page spread with hero image, large pullquote, and two-column story.",
    },
    TemplateInfo {
        id: "novel-chapter",
        name: "Classic Novel / Book Spread",
        category: "Book",
        description: "Elegant book spread with running heads, chapter heading, and calibrated single-column margins.",
    },
    TemplateInfo {
        id: "underground-zine",
        name: "Underground Zine / Pamphlet",
        category: "Zine",
        description: "High-contrast DIY aesthetic with bold geometric blocks, angled headers, and raw cutout frames.",
    },
    TemplateInfo {
        id: "architecture-monograph",
        name: "Architectural Monograph (Showcase)",
        category: "Magazine",
        description: "Striking modern architectural layout with full-bleed hero frame, 3-line drop cap, justified 2-column story, and pullquote.",
    },
];

pub fn create_template_spread(
    template_id: &str,
    spread_index: usize,
    start_page_num: u32,
) -> Option<Spread> {
    let tag = format!("{spread_index}-{start_page_num}");
    let p1 = format!("page-{tag}-1");
    let p2 = format!("page-{tag}-2");
    match template_id {
        "editorial-feature" => Some(Spread {
            id: format!("spread-template-{tag}"),
            spread_index: spread_index as i32,
            master_spread_id: None,
            detached_master_element_ids: None,
            pages: vec![
                Page { id: p1.clone(), page_number: start_page_num, side: "left".into(), section: None },
                Page { id: p2.clone(), page_number: start_page_num + 1, side: "right".into(), section: None },
            ],
            elements: vec![
                CanvasElement::from(ImageElement {
                    id: format!("elem-tmpl-img-{tag}"),
                    page_id: p1.clone(),
                    x: 18.0, y: 20.0, width: 174.0, height: 200.0, z_index: 1,
                    fit_mode: "fill".into(), border_color: "#222222".into(), border_width_mm: 0.4,
                    caption: Some("Figure 1: Visual Artifacts of the Print Era".into()),
                    ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-tmpl-pq-{tag}"),
                    page_id: p1,
                    x: 22.0, y: 228.0, width: 166.0, height: 48.0, z_index: 2,
                    text: "“Typography is the craft of endowing human language with a durable visual form.”".into(),
                    font_family: "Playfair Display, Georgia, serif".into(), font_size_pt: 17.0, line_height: 1.3,
                    letter_spacing_pt: 0.2, color: "#111111".into(), alignment: "left".into(),
                    background_color: "#f5f5f5".into(), border_color: "#e0e0e0".into(), border_width_mm: 0.4, padding_mm: 4.0,
                    ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-tmpl-hl-{tag}"),
                    page_id: p2.clone(),
                    x: 20.0, y: 20.0, width: 170.0, height: 38.0, z_index: 2,
                    text: "The Art of Visual Cadence".into(),
                    font_family: "Playfair Display, serif".into(), font_size_pt: 28.0, line_height: 1.15,
                    letter_spacing_pt: 0.5, color: "#111111".into(), alignment: "left".into(), padding_mm: 1.0,
                    ..Default::default()
                }),
                CanvasElement::from(ShapeElement {
                    id: format!("elem-tmpl-line-{tag}"),
                    page_id: p2.clone(),
                    x: 20.0, y: 60.0, width: 170.0, height: 1.0, z_index: 2,
                    shape_kind: "line".into(), fill_color: "#111111".into(), stroke_color: "#111111".into(),
                    stroke_width_mm: 0.5, stroke_dash: "solid".into(),
                    ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-tmpl-body-{tag}"),
                    page_id: p2,
                    x: 20.0, y: 65.0, width: 170.0, height: 205.0, z_index: 3,
                    text: "Good typography begins with respect for the reader's eye. When a passage is set in proportion, the eye travels effortlessly across the line, suspended in a rhythm established by leading and tracking.\n\nThe relationship between column width and font size is not arbitrary. An optimal line of text contains between 55 and 75 characters. When lines are stretched too wide, the reader loses their place upon the return sweep; when set too narrow, the cadence fractures into restless hyphenation.\n\nBy composing upon a disciplined grid, the designer creates visual hierarchy. Margins are not wasted space—they are the breathing room that frames the text, insulating human contemplation from the chaotic edge of the sheet.".into(),
                    font_family: "Merriweather, Georgia, serif".into(), font_size_pt: 9.5, line_height: 1.5,
                    letter_spacing_pt: 0.1, color: "#2a2a2a".into(), alignment: "justify".into(),
                    columns: 2, column_gutter_mm: 6.0, padding_mm: 2.0,
                    ..Default::default()
                }),
            ].into(),
        }),
        "novel-chapter" => Some(Spread {
            id: format!("spread-book-{tag}"),
            spread_index: spread_index as i32,
            master_spread_id: None,
            detached_master_element_ids: None,
            pages: vec![
                Page { id: p1.clone(), page_number: start_page_num, side: "left".into(), section: None },
                Page { id: p2.clone(), page_number: start_page_num + 1, side: "right".into(), section: None },
            ],
            elements: vec![
                CanvasElement::from(TextElement {
                    id: format!("elem-book-rh1-{tag}"), page_id: p1.clone(),
                    x: 25.0, y: 15.0, width: 160.0, height: 8.0, opacity: 0.7, z_index: 1,
                    text: "THE WINTER ARCHIVES".into(), font_family: "Playfair Display, serif".into(),
                    font_size_pt: 8.0, line_height: 1.0, letter_spacing_pt: 2.0, color: "#555555".into(),
                    alignment: "center".into(), padding_mm: 0.0, ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-book-pg1-{tag}"), page_id: p1.clone(),
                    x: 20.0, y: 280.0, width: 20.0, height: 8.0, opacity: 0.8, z_index: 1,
                    text: start_page_num.to_string(), font_family: "Playfair Display, serif".into(),
                    font_size_pt: 9.0, line_height: 1.0, color: "#444444".into(), alignment: "left".into(),
                    padding_mm: 0.0, ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-book-text1-{tag}"), page_id: p1,
                    x: 30.0, y: 35.0, width: 150.0, height: 235.0, z_index: 2,
                    text: "The train crossed the viaduct just as the evening fog began to settle over the slate roofs of the valley. In the dim carriage, the overhead lamp flickered once, casting long amber shadows across the worn velvet upholstery.\n\nOutside, the river was invisible beneath the mist, betrayed only by the intermittent clatter of the iron wheels vibrating through the trestles. He turned the page of his notebook, the sound of crisp vellum cutting through the steady rhythm of the engine. There was nothing left to amend; the letters had already been posted from the terminal at dawn.".into(),
                    font_family: "Merriweather, Georgia, serif".into(), font_size_pt: 10.5, line_height: 1.6,
                    letter_spacing_pt: 0.1, color: "#1a1a1a".into(), alignment: "justify".into(), padding_mm: 2.0,
                    ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-book-rh2-{tag}"), page_id: p2.clone(),
                    x: 25.0, y: 15.0, width: 160.0, height: 8.0, opacity: 0.7, z_index: 1,
                    text: "CHAPTER FOUR".into(), font_family: "Playfair Display, serif".into(),
                    font_size_pt: 8.0, line_height: 1.0, letter_spacing_pt: 2.0, color: "#555555".into(),
                    alignment: "center".into(), padding_mm: 0.0, ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-book-pg2-{tag}"), page_id: p2.clone(),
                    x: 170.0, y: 280.0, width: 20.0, height: 8.0, opacity: 0.8, z_index: 1,
                    text: (start_page_num + 1).to_string(), font_family: "Playfair Display, serif".into(),
                    font_size_pt: 9.0, line_height: 1.0, color: "#444444".into(), alignment: "right".into(),
                    padding_mm: 0.0, ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-book-chap-title-{tag}"), page_id: p2.clone(),
                    x: 30.0, y: 65.0, width: 150.0, height: 25.0, z_index: 2,
                    text: "IV. The Clockmaker’s Threshold".into(), font_family: "Playfair Display, serif".into(),
                    font_size_pt: 18.0, line_height: 1.2, letter_spacing_pt: 0.5, color: "#111111".into(),
                    alignment: "center".into(), padding_mm: 1.0, ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-book-text2-{tag}"), page_id: p2,
                    x: 30.0, y: 100.0, width: 150.0, height: 170.0, z_index: 2,
                    text: "It was half past midnight when the bells at Saint Jude began their uneven tolling. In the narrow shop on Mercer Street, the air smelled of watch oil, dried orange peel, and the faint metallic dust of brass filings.\n\nMaster Corren adjusted his loupe, the single magnification lens held tightly in the crease of his left brow. On the green felt mat before him lay the escapement wheel of a marine chronometer, its teeth no thicker than eyelashes.".into(),
                    font_family: "Merriweather, Georgia, serif".into(), font_size_pt: 10.5, line_height: 1.6,
                    letter_spacing_pt: 0.1, color: "#1a1a1a".into(), alignment: "justify".into(), padding_mm: 2.0,
                    ..Default::default()
                }),
            ].into(),
        }),
        "underground-zine" => Some(Spread {
            id: format!("spread-zine-{tag}"),
            spread_index: spread_index as i32,
            master_spread_id: None,
            detached_master_element_ids: None,
            pages: vec![
                Page { id: p1.clone(), page_number: start_page_num, side: "left".into(), section: None },
                Page { id: p2.clone(), page_number: start_page_num + 1, side: "right".into(), section: None },
            ],
            elements: vec![
                CanvasElement::from(ShapeElement {
                    id: format!("elem-zine-bg-{tag}"), page_id: p1.clone(),
                    x: 10.0, y: 15.0, width: 190.0, height: 40.0, z_index: 1,
                    shape_kind: "rectangle".into(), fill_color: "#111111".into(), stroke_color: "#111111".into(),
                    stroke_width_mm: 0.0, stroke_dash: "solid".into(), ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-zine-title-{tag}"), page_id: p1.clone(),
                    x: 15.0, y: 20.0, width: 180.0, height: 30.0, z_index: 2,
                    text: "MANIFESTO // ISSUE 00".into(), font_family: "Space Grotesk, sans-serif".into(),
                    font_size_pt: 24.0, line_height: 1.0, letter_spacing_pt: 2.0, color: "#ffffff".into(),
                    alignment: "left".into(), padding_mm: 1.0, ..Default::default()
                }),
                CanvasElement::from(ImageElement {
                    id: format!("elem-zine-img-{tag}"), page_id: p1.clone(),
                    x: 15.0, y: 65.0, width: 180.0, height: 120.0, z_index: 2,
                    fit_mode: "fill".into(), border_color: "#111111".into(), border_width_mm: 1.0,
                    caption: Some("[RAW PASTEBOARD FRAME]".into()), ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-zine-box-{tag}"), page_id: p1,
                    x: 15.0, y: 195.0, width: 180.0, height: 80.0, z_index: 2,
                    text: "DO IT YOURSELF.\nPRINT IT ON CHEAP PAPER.\nDISTRIBUTE IT IN ALLEYWAYS.\nNEVER PAY FOR A LICENSE TO COMMUNICATE.".into(),
                    font_family: "Space Grotesk, sans-serif".into(), font_size_pt: 13.0, line_height: 1.4,
                    letter_spacing_pt: 1.0, color: "#111111".into(), alignment: "left".into(),
                    background_color: "#ffe600".into(), border_color: "#111111".into(), border_width_mm: 1.0,
                    padding_mm: 6.0, ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-zine-right-text-{tag}"), page_id: p2,
                    x: 15.0, y: 20.0, width: 180.0, height: 255.0, z_index: 2,
                    text: "The monopoly of publishing tools has distorted our relationship with literature. When software requires constant telemetry, cloud authorization, and monthly subscription deductions, the medium ceases to be neutral.\n\nEvery independent creator who has ever stapled together twenty photocopied sheets at midnight knows the tactile ecstasy of unfiltered distribution.\n\nRecto is not merely software; it is a declaration of independence for everyone who believes words deserve physical weight without corporate gatekeepers.".into(),
                    font_family: "Inter, system-ui, sans-serif".into(), font_size_pt: 9.0, line_height: 1.45,
                    color: "#111111".into(), alignment: "justify".into(), columns: 3, column_gutter_mm: 5.0,
                    border_color: "#111111".into(), border_width_mm: 0.5, padding_mm: 4.0, ..Default::default()
                }),
            ].into(),
        }),
        "architecture-monograph" => Some(Spread {
            id: format!("spread-arch-{tag}"),
            spread_index: spread_index as i32,
            master_spread_id: None,
            detached_master_element_ids: None,
            pages: vec![
                Page { id: p1.clone(), page_number: start_page_num, side: "left".into(), section: None },
                Page { id: p2.clone(), page_number: start_page_num + 1, side: "right".into(), section: None },
            ],
            elements: vec![
                CanvasElement::from(TextElement {
                    id: format!("elem-arch-folio-left-{tag}"), page_id: p1.clone(),
                    x: 20.0, y: 12.0, width: 80.0, height: 6.0, opacity: 0.6, z_index: 1,
                    text: format!("0{start_page_num}  ·  STUDIO ARCHIVES"),
                    font_family: "Inter, sans-serif".into(), font_size_pt: 7.0, line_height: 1.0,
                    letter_spacing_pt: 1.5, color: "#333333".into(), alignment: "left".into(), ..Default::default()
                }),
                CanvasElement::from(ImageElement {
                    id: format!("elem-arch-hero-{tag}"), page_id: p1.clone(),
                    x: 20.0, y: 24.0, width: 170.0, height: 180.0, z_index: 1,
                    fit_mode: "fill".into(), border_color: "#18181b".into(), border_width_mm: 0.3,
                    caption: Some("Figure 4.2: Tectonic geometry and raw concrete volume, Kyoto.".into()),
                    ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-arch-quote-{tag}"), page_id: p1,
                    x: 24.0, y: 218.0, width: 162.0, height: 48.0, z_index: 2,
                    text: "“Architecture is the learned game, correct and magnificent, of forms assembled in the light.”".into(),
                    font_family: "Playfair Display, Georgia, serif".into(), font_size_pt: 15.0, line_height: 1.35,
                    letter_spacing_pt: 0.3, color: "#111111".into(), alignment: "left".into(),
                    background_color: "#fafafa".into(), border_color: "#e4e4e7".into(), border_width_mm: 0.4,
                    padding_mm: 4.0, ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-arch-rh-right-{tag}"), page_id: p2.clone(),
                    x: 110.0, y: 12.0, width: 80.0, height: 6.0, opacity: 0.6, z_index: 1,
                    text: format!("MONOGRAPHIC REVIEW  ·  0{}", start_page_num + 1),
                    font_family: "Inter, sans-serif".into(), font_size_pt: 7.0, line_height: 1.0,
                    letter_spacing_pt: 1.5, color: "#333333".into(), alignment: "right".into(), ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-arch-hl-{tag}"), page_id: p2.clone(),
                    x: 20.0, y: 24.0, width: 170.0, height: 38.0, z_index: 2,
                    text: "Monolithic Forms in Concrete & Light".into(),
                    font_family: "Playfair Display, serif".into(), font_size_pt: 26.0, line_height: 1.15,
                    letter_spacing_pt: 0.4, color: "#09090b".into(), alignment: "left".into(), ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-arch-sub-{tag}"), page_id: p2.clone(),
                    x: 20.0, y: 64.0, width: 170.0, height: 16.0, opacity: 0.8, z_index: 2,
                    text: "An investigation into material honesty, tectonic articulation, and shadow.".into(),
                    font_family: "Inter, sans-serif".into(), font_size_pt: 10.0, line_height: 1.3,
                    letter_spacing_pt: 0.2, color: "#52525b".into(), alignment: "left".into(), ..Default::default()
                }),
                CanvasElement::from(TextElement {
                    id: format!("elem-arch-body-{tag}"), page_id: p2,
                    x: 20.0, y: 86.0, width: 170.0, height: 185.0, z_index: 2,
                    text: "When we examine the spatial syntax of postwar brutalism, the primary sensation is not weight, but proportion. Concrete reveals the grain of its wooden shuttering; each pour marks a moment frozen in mineral time.\n\nThe dialogue between structure and envelope ceases to be academic when sunlight enters at an acute raking angle. Walls become canvas, shadowed recesses frame silence, and the building speaks directly to human scale.\n\nEvery detail in this monograph was calibrated with optical margin alignment and Knuth-Plass line breaking, ensuring typographic cadence matches the architectural discipline of the subject.".into(),
                    font_family: "Inter, sans-serif".into(), font_size_pt: 9.5, line_height: 1.45,
                    color: "#18181b".into(), alignment: "justify".into(), columns: 2, column_gutter_mm: 6.0,
                    drop_cap_lines: Some(3), optical_margin_alignment: Some(true), padding_mm: 1.0,
                    ..Default::default()
                }),
            ].into(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_every_registered_template() {
        for tmpl in TEMPLATES {
            let spread = create_template_spread(tmpl.id, 0, 1).expect("template spread");
            assert_eq!(spread.pages.len(), 2);
            assert!(!spread.elements.is_empty());
        }
    }
}
