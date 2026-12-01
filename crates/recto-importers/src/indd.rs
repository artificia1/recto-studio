use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::types::{
    BaselineGridSettings, CanvasElement, ImageElement, Page, PagePreset, ProjectState, Spread,
    TextElement,
};

pub const INDD_SIGNATURE: [u8; 16] = [
    0x06, 0x06, 0xed, 0xf5, 0xd8, 0x1d, 0x46, 0xe5, 0xbd, 0x31, 0xef, 0xe7, 0xfe, 0x74, 0xb7, 0x1d,
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InddBinaryHeader {
    pub sector_size: u32,
    pub endianness: String,
    pub is_valid_signature: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InddFontRef {
    pub name: String,
    pub family: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InddSwatchRef {
    pub name: String,
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InddMetadata {
    pub is_indd: bool,
    pub title: Option<String>,
    pub creator: Option<String>,
    pub creator_tool: Option<String>,
    pub create_date: Option<String>,
    pub modify_date: Option<String>,
    pub page_count: u32,
    pub fonts: Vec<InddFontRef>,
    pub swatches: Vec<InddSwatchRef>,
    pub thumbnail_base64: Option<String>,
    pub thumbnail_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InddAnalysisReport {
    pub header: Option<InddBinaryHeader>,
    pub metadata: InddMetadata,
    pub carved_stories: Vec<String>,
    pub total_bytes: usize,
    pub sector_count: usize,
    pub xmp_offset: usize,
    pub xmp_length: usize,
}

pub fn is_indd_buffer(bytes: &[u8]) -> bool {
    bytes.len() >= 16 && bytes[..16] == INDD_SIGNATURE
}

pub fn parse_indd_binary_header(bytes: &[u8]) -> Option<InddBinaryHeader> {
    if !is_indd_buffer(bytes) || bytes.len() < 36 {
        return None;
    }
    let le = bytes.get(24).copied().unwrap_or(1) != 2;
    let sector_raw = if le {
        u32::from_le_bytes(bytes[28..32].try_into().ok()?)
    } else {
        u32::from_be_bytes(bytes[28..32].try_into().ok()?)
    };
    let sector_size = if (512..=65536).contains(&sector_raw) {
        sector_raw
    } else {
        4096
    };
    Some(InddBinaryHeader {
        sector_size,
        endianness: if le { "little" } else { "big" }.into(),
        is_valid_signature: true,
    })
}

pub fn extract_indd_xmp(bytes: &[u8]) -> Option<String> {
    let raw: String = bytes.iter().map(|&b| b as char).collect();
    let start = raw.find("<?xpacket begin")?;
    let end = raw[start..].find("<?xpacket end")? + start;
    let close = raw[end..].find('>')? + end;
    Some(raw[start..=close].to_string())
}

pub fn parse_indd_metadata(bytes: &[u8]) -> InddMetadata {
    let is_indd = is_indd_buffer(bytes);
    let Some(xmp) = extract_indd_xmp(bytes) else {
        return InddMetadata {
            is_indd,
            title: None,
            creator: None,
            creator_tool: None,
            create_date: None,
            modify_date: None,
            page_count: 0,
            fonts: Vec::new(),
            swatches: Vec::new(),
            thumbnail_base64: None,
            thumbnail_data_url: None,
        };
    };

    let capture1 = |pat: &str| -> Option<String> {
        Regex::new(pat)
            .ok()?
            .captures(&xmp)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_string())
    };

    let title = capture1(r"<dc:title>[\s\S]*?<rdf:li[^>]*>([^<]+)</rdf:li>[\s\S]*?</dc:title>")
        .or_else(|| capture1(r"<dc:title>([^<]+)</dc:title>"));
    let creator =
        capture1(r"<dc:creator>[\s\S]*?<rdf:li[^>]*>([^<]+)</rdf:li>[\s\S]*?</dc:creator>");
    let creator_tool = capture1(r"<xmp:CreatorTool>([^<]+)</xmp:CreatorTool>");
    let create_date = capture1(r"<xmp:CreateDate>([^<]+)</xmp:CreateDate>");
    let modify_date = capture1(r"<xmp:ModifyDate>([^<]+)</xmp:ModifyDate>");
    let page_count = capture1(r"<xmpTPg:NPages>(\d+)</xmpTPg:NPages>")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);

    let mut fonts = Vec::new();
    let mut font_seen = HashSet::new();
    if let Ok(re) = Regex::new(
        r"<stFnt:fontName>([^<]+)</stFnt:fontName>[\s\S]*?<stFnt:fontFamily>([^<]+)</stFnt:fontFamily>",
    ) {
        for caps in re.captures_iter(&xmp) {
            let name = caps[1].trim().to_string();
            let family = caps[2].trim().to_string();
            if font_seen.insert(name.clone()) {
                fonts.push(InddFontRef { name, family });
            }
        }
    }
    if fonts.is_empty() {
        if let Ok(re) = Regex::new(r"<stFnt:fontName>([^<]+)</stFnt:fontName>") {
            for caps in re.captures_iter(&xmp) {
                let name = caps[1].trim().to_string();
                if font_seen.insert(name.clone()) {
                    let family = name.split('-').next().unwrap_or(&name).to_string();
                    fonts.push(InddFontRef { name, family });
                }
            }
        }
    }

    let mut swatches = Vec::new();
    let mut swatch_seen = HashSet::new();
    if let Ok(re) = Regex::new(
        r"<xmpG:swatchName>([^<]+)</xmpG:swatchName>[\s\S]*?<xmpG:mode>([^<]+)</xmpG:mode>",
    ) {
        for caps in re.captures_iter(&xmp) {
            let name = caps[1].trim().to_string();
            let mode = caps[2].trim().to_string();
            if swatch_seen.insert(name.clone()) {
                swatches.push(InddSwatchRef { name, mode });
            }
        }
    }

    let thumb_b64 = capture1(r"<xmpGImg:image>([\s\S]*?)</xmpGImg:image>").and_then(|s| {
        let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (clean.len() > 20).then_some(clean)
    });
    let thumb_url = thumb_b64
        .as_ref()
        .map(|b| format!("data:image/jpeg;base64,{b}"));

    InddMetadata {
        is_indd,
        title,
        creator,
        creator_tool,
        create_date,
        modify_date,
        page_count,
        fonts,
        swatches,
        thumbnail_base64: thumb_b64,
        thumbnail_data_url: thumb_url,
    }
}

pub fn carve_utf16_stories(bytes: &[u8]) -> Vec<String> {
    let word_re = Regex::new(r"\b[a-zA-Z]{3,}\b").unwrap();
    let mut stories = Vec::new();
    let mut seen = HashSet::new();

    for offset in [0usize, 1] {
        let mut current = String::new();
        let mut i = offset;
        while i + 1 < bytes.len() {
            let lo = bytes[i];
            let hi = bytes[i + 1];
            let printable =
                hi == 0 && ((32..=126).contains(&lo) || matches!(lo, 9 | 10 | 13) || lo >= 160);
            if printable {
                current.push(lo as char);
            } else {
                let trimmed = current.trim().to_string();
                if trimmed.len() >= 12
                    && !trimmed.starts_with("<?xml")
                    && !trimmed.starts_with("<x:")
                    && !trimmed.contains("xmlns:")
                    && word_re.is_match(&trimmed)
                    && seen.insert(trimmed.clone())
                {
                    stories.push(trimmed);
                }
                current.clear();
            }
            i += 2;
        }
        let trimmed = current.trim().to_string();
        if trimmed.len() >= 12
            && !trimmed.starts_with('<')
            && word_re.is_match(&trimmed)
            && seen.insert(trimmed.clone())
        {
            stories.push(trimmed);
        }
    }
    stories
}

pub fn analyze_indd_binary_structure(bytes: &[u8]) -> InddAnalysisReport {
    let header = parse_indd_binary_header(bytes);
    let metadata = parse_indd_metadata(bytes);
    let carved_stories = carve_utf16_stories(bytes);
    let raw: String = bytes.iter().map(|&b| b as char).collect();
    let (xmp_offset, xmp_length) = match raw.find("<?xpacket begin") {
        Some(start) => {
            let end = raw[start..]
                .find("<?xpacket end")
                .map(|e| e + 20)
                .unwrap_or(0);
            (start, end)
        }
        None => (0, 0),
    };
    let sector_size = header
        .as_ref()
        .map(|h| h.sector_size as usize)
        .unwrap_or(4096);
    InddAnalysisReport {
        header,
        metadata,
        carved_stories,
        total_bytes: bytes.len(),
        sector_count: bytes.len().div_ceil(sector_size),
        xmp_offset,
        xmp_length,
    }
}

fn build_indd_elements(
    metadata: &InddMetadata,
    page_id: &str,
    page_w: f64,
    page_h: f64,
    include_thumb: bool,
) -> Vec<CanvasElement> {
    let mut elements = Vec::new();
    if include_thumb {
        if let Some(url) = &metadata.thumbnail_data_url {
            elements.push(CanvasElement::from(ImageElement {
                id: format!("indd-thumb-{page_id}"),
                name: Some(format!(
                    "InDesign Preview ({})",
                    metadata.title.as_deref().unwrap_or("Page 1")
                )),
                page_id: page_id.into(),
                x: 10.0,
                y: 10.0,
                width: page_w - 20.0,
                height: page_h - 50.0,
                opacity: 0.95,
                z_index: 1,
                src: url.as_str().into(),
                fit_mode: "fit".into(),
                border_color: "transparent".into(),
                border_width_mm: 0.0,
                ..Default::default()
            }));
        }
    }
    let title = metadata.title.as_deref().unwrap_or("InDesign Project");
    let fonts_list: String = if metadata.fonts.is_empty() {
        "(not listed)".into()
    } else {
        metadata
            .fonts
            .iter()
            .take(4)
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let swatches_list: String = if metadata.swatches.is_empty() {
        "(not listed)".into()
    } else {
        metadata
            .swatches
            .iter()
            .take(4)
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let page_count_label = if metadata.page_count > 0 {
        metadata.page_count.to_string()
    } else {
        "unknown".into()
    };

    elements.push(CanvasElement::from(TextElement {
        id: format!("indd-meta-{page_id}"),
        name: Some("InDesign Metadata Card".into()),
        page_id: page_id.into(),
        x: 10.0,
        y: page_h - 36.0,
        width: page_w - 20.0,
        height: 26.0,
        z_index: 2,
        text: format!(
            "RECOVERED CONTENT: {title}\nOriginal layout unavailable. XMP page count: {page_count_label}. This is an A4 recovery workspace.\nFonts listed in metadata: {fonts_list}\nColours listed in metadata: {swatches_list}"
        ),
        font_family: "sans-serif".into(),
        font_size_pt: 8.0,
        line_height: 1.35,
        color: "#0d99ff".into(),
        background_color: "#090d16".into(),
        border_color: "#1e293b".into(),
        border_width_mm: 0.5,
        padding_mm: 2.5,
        ..Default::default()
    }));
    elements
}

pub fn parse_indd_to_project_state(
    bytes: &[u8],
    file_name: Option<&str>,
) -> Result<ProjectState, String> {
    if !is_indd_buffer(bytes) || bytes.len() < 36 {
        return Err("This file has no valid INDD signature.".into());
    }
    if bytes.len() > 128 * 1024 * 1024 {
        return Err(
            "Recovery supports files up to 128 MB. Export IDML for larger documents.".into(),
        );
    }
    let metadata = parse_indd_metadata(bytes);
    let fragments = carve_utf16_stories(bytes);
    if fragments.is_empty() && metadata.thumbnail_data_url.is_none() {
        return Err("No readable text fragments or preview were recovered. Export IDML from InDesign to import the document.".into());
    }
    let mut state = initial_editorial_state();
    let fallback_name = file_name
        .and_then(|n| n.rsplit_once('.').map(|(stem, _)| stem))
        .unwrap_or("InDesign document");
    state.settings.title = format!(
        "{} (Recovered content)",
        metadata.title.as_deref().unwrap_or(fallback_name)
    );
    state.settings.preset = PagePreset::A4;
    state.settings.width_mm = 210.0;
    state.settings.height_mm = 297.0;
    state.settings.facing_pages = false;
    state.settings.column_count = 1;
    state.settings.baseline_grid = BaselineGridSettings {
        enabled: false,
        increment_pt: 12.0,
        start_mm: 20.0,
    };
    state.spreads.clear();
    state.master_spreads.clear();
    state.paragraph_styles.clear();
    state.character_styles = Some(Vec::new());
    state.embedded_fonts = Some(Vec::new());
    state.cross_references = Some(Vec::new());
    state.index_entries = Some(Vec::new());
    state.comments = Some(Vec::new());
    state.selected_element_id = None;
    state.selected_element_ids.clear();
    state.active_spread_index = 0;
    state.pan_x = 0.0;
    state.pan_y = 0.0;
    state.zoom = 0.85;
    state.show_baseline_grid = false;

    if metadata.thumbnail_data_url.is_some() {
        state.spreads.push(Spread {
            id: "indd-preview".into(),
            spread_index: 0,
            pages: vec![Page {
                id: "indd-preview-page".into(),
                page_number: 1,
                side: "single".into(),
                section: None,
            }],
            elements: build_indd_elements(&metadata, "indd-preview-page", 210.0, 297.0, true)
                .into(),
            master_spread_id: None,
            detached_master_element_ids: None,
        });
    }
    if !fragments.is_empty() {
        let page_id = "indd-fragments-page".to_string();
        let text = fragments
            .iter()
            .enumerate()
            .map(|(i, f)| format!("[Recovered fragment {}]\n{f}", i + 1))
            .collect::<Vec<_>>()
            .join("\n\n");
        let frame = CanvasElement::from(TextElement {
            id: "indd-recovered-text".into(),
            name: Some("Recovered fragments (original order unknown)".into()),
            page_id: page_id.clone(),
            x: 20.0,
            y: 20.0,
            width: 170.0,
            height: 235.0,
            z_index: 1,
            text: text.clone(),
            raw_story_text: Some(text),
            font_family: "serif".into(),
            font_size_pt: 11.0,
            line_height: 1.4,
            color: "#111111".into(),
            padding_mm: 2.0,
            ..Default::default()
        });
        let mut elements = vec![frame];
        elements.extend(build_indd_elements(
            &metadata, &page_id, 210.0, 297.0, false,
        ));
        let idx = state.spreads.len();
        state.spreads.push(Spread {
            id: "indd-fragments".into(),
            spread_index: idx as i32,
            pages: vec![Page {
                id: page_id,
                page_number: idx as u32 + 1,
                side: "single".into(),
                section: None,
            }],
            elements: elements.into(),
            master_spread_id: None,
            detached_master_element_ids: None,
        });
        state.active_spread_index = idx;
        state.selected_element_id = Some("indd-recovered-text".into());
        state.selected_element_ids = vec!["indd-recovered-text".into()];
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carves_utf16_and_xmp_from_indd_bytes() {
        let mut data = vec![0u8; 64];
        data[..16].copy_from_slice(&INDD_SIGNATURE);
        data[24] = 1;
        data[28..32].copy_from_slice(&4096u32.to_le_bytes());
        let xmp = br#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta><rdf:RDF><rdf:Description><dc:title><rdf:Alt><rdf:li>Test Indd</rdf:li></rdf:Alt></dc:title><xmpTPg:NPages>12</xmpTPg:NPages></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#;
        data.extend_from_slice(xmp);
        for ch in "Hello Recovered Manuscript Chapter".encode_utf16() {
            data.extend_from_slice(&ch.to_le_bytes());
        }
        data.extend_from_slice(&[0u8; 8]);
        let st = parse_indd_to_project_state(&data, Some("draft.indd")).unwrap();
        assert_eq!(st.settings.title, "Test Indd (Recovered content)");
        assert!(!st.spreads.is_empty());
    }
}
