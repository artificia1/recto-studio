use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PagePreset {
    #[default]
    A4,
    #[serde(rename = "US-Letter")]
    UsLetter,
    #[serde(rename = "Book-Trade-6x9")]
    BookTrade6x9,
    #[serde(rename = "Digest-5.5x8.5")]
    Digest55x85,
    #[serde(rename = "Zine-A5")]
    ZineA5,
    Custom,
}

impl From<&str> for PagePreset {
    fn from(value: &str) -> Self {
        match value.trim() {
            "US-Letter" | "UsLetter" => Self::UsLetter,
            "Book-Trade-6x9" | "BookTrade6x9" => Self::BookTrade6x9,
            "Digest-5.5x8.5" | "Digest55x85" => Self::Digest55x85,
            "Zine-A5" | "ZineA5" => Self::ZineA5,
            "Custom" => Self::Custom,
            _ => Self::A4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageDimension {
    pub name: String,
    pub width_mm: f64,
    pub height_mm: f64,
}

pub fn page_preset_dimension(preset: &PagePreset) -> PageDimension {
    match preset {
        PagePreset::A4 => PageDimension {
            name: "A4 (210 × 297 mm)".into(),
            width_mm: 210.0,
            height_mm: 297.0,
        },
        PagePreset::UsLetter => PageDimension {
            name: "US Letter (8.5 × 11 in)".into(),
            width_mm: 215.9,
            height_mm: 279.4,
        },
        PagePreset::BookTrade6x9 => PageDimension {
            name: "Trade Book (6 × 9 in)".into(),
            width_mm: 152.4,
            height_mm: 228.6,
        },
        PagePreset::Digest55x85 => PageDimension {
            name: "Digest (5.5 × 8.5 in)".into(),
            width_mm: 139.7,
            height_mm: 215.9,
        },
        PagePreset::ZineA5 => PageDimension {
            name: "Zine / A5 (148 × 210 mm)".into(),
            width_mm: 148.0,
            height_mm: 210.0,
        },
        PagePreset::Custom => PageDimension {
            name: "Custom Dimension".into(),
            width_mm: 210.0,
            height_mm: 297.0,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageMargins {
    pub top_mm: f64,
    pub bottom_mm: f64,
    pub inside_mm: f64,
    pub outside_mm: f64,
}

impl Default for PageMargins {
    fn default() -> Self {
        PageMargins {
            top_mm: 20.0,
            bottom_mm: 20.0,
            inside_mm: 25.0,
            outside_mm: 18.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineGridSettings {
    pub enabled: bool,
    pub increment_pt: f64,
    pub start_mm: f64,
}

impl Default for BaselineGridSettings {
    fn default() -> Self {
        BaselineGridSettings {
            enabled: true,
            increment_pt: 12.0,
            start_mm: 20.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Footnote {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor_version: Option<u32>,
    pub id: String,
    pub number: u32,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootnoteSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numbering_style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub separator_rule_width_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub separator_rule_thickness_pt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size_pt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IccProfileAsset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorManagementSettings {
    pub output_profile: IccProfileAsset,
    pub intent: String,
    pub black_point_compensation: bool,
    pub preserve_pure_black: bool,
    pub convert_pdf: bool,
    pub tac_limit: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_management: Option<ColorManagementSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub title: String,
    pub preset: PagePreset,
    pub width_mm: f64,
    pub height_mm: f64,
    pub facing_pages: bool,
    pub bleed_mm: f64,
    pub margins: PageMargins,
    pub column_count: u32,
    pub column_gutter_mm: f64,
    pub baseline_grid: BaselineGridSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icc_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overprint_black: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footnotes: Vec<Footnote>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footnote_settings: Option<FootnoteSettings>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

impl Default for DocumentSettings {
    fn default() -> Self {
        DocumentSettings {
            color_management: None,
            language: Some("en-US".into()),
            author: None,
            identifier: None,
            title: "Recto Editorial Spread".into(),
            preset: PagePreset::A4,
            width_mm: 210.0,
            height_mm: 297.0,
            facing_pages: true,
            bleed_mm: 3.0,
            margins: PageMargins::default(),
            column_count: 2,
            column_gutter_mm: 6.0,
            baseline_grid: BaselineGridSettings::default(),
            color_mode: Some("cmyk".into()),
            icc_profile: Some("FOGRA39".into()),
            overprint_black: None,
            footnotes: Vec::new(),
            footnote_settings: Some(FootnoteSettings {
                numbering_style: Some("superscript".into()),
                separator_rule_width_mm: Some(30.0),
                separator_rule_thickness_pt: Some(0.5),
                font_size_pt: Some(8.0),
                font_family: None,
                scope: Some("document".into()),
            }),
            extra: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OpenTypeFeatures {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ligatures: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_caps: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_style_figures: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fractions: Option<bool>,
    #[serde(flatten)]
    pub extra: HashMap<String, bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepStyleRule {
    pub id: String,
    pub pattern: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedStyleRule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub through: String,
    pub count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineStyleRule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub line_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_line_indent_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_indent_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_indent_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_before_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_after_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub based_on_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_properties: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_with_next: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_together: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orphan_lines: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widow_lines: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hyphenate: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cjk_line_break: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    pub id: String,
    pub name: String,
    pub font_family: String,
    pub font_size_pt: f64,
    pub line_height: f64,
    pub letter_spacing_pt: f64,
    pub color: String,
    pub alignment: String,
    pub snap_to_baseline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_cap_lines: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optical_margin_alignment: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_type_features: Option<OpenTypeFeatures>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grep_styles: Option<Vec<GrepStyleRule>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_lines: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shading_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shading_padding_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shading_border_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shading_border_width_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span_columns: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_columns: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nested_styles: Option<Vec<NestedStyleRule>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_styles: Option<LineStyleRule>,
}

impl Default for ParagraphStyle {
    fn default() -> Self {
        ParagraphStyle {
            first_line_indent_mm: None,
            left_indent_mm: None,
            right_indent_mm: None,
            space_before_mm: None,
            space_after_mm: None,
            based_on_id: None,
            inherited_properties: None,
            keep_with_next: None,
            keep_together: None,
            orphan_lines: None,
            widow_lines: None,
            hyphenate: None,
            language: None,
            cjk_line_break: None,
            bold: None,
            italic: None,
            id: String::new(),
            name: String::new(),
            font_family: "serif".into(),
            font_size_pt: 12.0,
            line_height: 1.2,
            letter_spacing_pt: 0.0,
            color: "#000000".into(),
            alignment: "left".into(),
            snap_to_baseline: false,
            drop_cap_lines: None,
            optical_margin_alignment: None,
            open_type_features: None,
            pdf_tag: None,
            grep_styles: None,
            balance_lines: None,
            shading_color: None,
            shading_padding_mm: None,
            shading_border_color: None,
            shading_border_width_mm: None,
            span_columns: None,
            split_columns: None,
            nested_styles: None,
            line_styles: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterStyle {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub based_on_id: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size_pt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFormatting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size_pt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryRunReference {
    pub target_element_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_paragraph_id: Option<String>,
    pub format: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryRun {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character_style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<StoryRunReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size_pt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

impl StoryRun {
    pub fn with_text(&self, text: String) -> Self {
        Self {
            text,
            character_style_id: self.character_style_id.clone(),
            note_id: self.note_id.clone(),
            index_id: self.index_id.clone(),
            reference: self.reference.clone(),
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            font_family: self.font_family.clone(),
            font_size_pt: self.font_size_pt,
            color: self.color.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryParagraph {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formatting: Option<Value>,
    pub runs: Vec<StoryRun>,
}

impl StoryParagraph {
    pub fn without_runs(&self) -> Self {
        Self {
            id: self.id.clone(),
            style_id: self.style_id.clone(),
            source_style: self.source_style.clone(),
            condition_id: self.condition_id.clone(),
            language: self.language.clone(),
            formatting: self.formatting.clone(),
            runs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoryContent {
    pub version: u32,
    pub paragraphs: Vec<StoryParagraph>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub id: String,
    pub name: String,
    pub color_hex: String,
    pub visible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub printable: Option<bool>,
    pub locked: bool,
    pub order: i32,
}

pub fn default_layers() -> Vec<Layer> {
    vec![
        Layer {
            id: "layer-1".into(),
            name: "Layer 1".into(),
            color_hex: "#0d99ff".into(),
            visible: true,
            printable: None,
            locked: false,
            order: 0,
        },
        Layer {
            id: "layer-2".into(),
            name: "Layer 2".into(),
            color_hex: "#e63946".into(),
            visible: true,
            printable: None,
            locked: false,
            order: 1,
        },
        Layer {
            id: "layer-3".into(),
            name: "Layer 3".into(),
            color_hex: "#2a9d8f".into(),
            visible: true,
            printable: None,
            locked: false,
            order: 2,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextWrapSettings {
    pub mode: String,
    pub standoff_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchoredObjectSettings {
    pub parent_text_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset_y_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alignment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElementShadow {
    pub color: String,
    pub blur_mm: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractiveFormField {
    #[serde(rename = "type")]
    pub field_type: String,
    pub field_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multiline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradientStop {
    pub offset: f64,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FillGradient {
    pub kind: String,
    pub start: Point,
    pub end: Point,
    pub stops: Vec<GradientStop>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum VectorDecoration {
    #[serde(rename = "hatch")]
    Hatch {
        color: String,
        angle: f64,
        spacing: f64,
        weight: f64,
        crossed: bool,
    },
    #[serde(rename = "mesh")]
    Mesh {
        columns: u32,
        rows: u32,
        colors: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrokePattern {
    pub dash: f64,
    pub gap: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextDataBinding {
    pub source: String,
    pub key_field: String,
    pub record_key: String,
    pub field: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratedTextFrame {
    pub kind: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnRuleSettings {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width_pt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inset_mm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextElement {
    pub id: String,
    pub page_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub opacity: f64,
    pub z_index: i32,
    pub locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_locked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonprinting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pasteboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_article: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decorative: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spot_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_overridden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive_field: Option<InteractiveFormField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_wrap: Option<TextWrapSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchoredObjectSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ElementShadow>,

    pub text: String,
    pub font_family: String,
    pub font_size_pt: f64,
    pub line_height: f64,
    pub letter_spacing_pt: f64,
    #[serde(default = "default_color")]
    pub color: String,
    pub alignment: String,
    pub columns: u32,
    pub column_gutter_mm: f64,
    pub background_color: String,
    pub border_color: String,
    pub border_width_mm: f64,
    #[serde(default)]
    pub padding_mm: f64,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub span_columns: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_columns: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_story_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_frame_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_frame_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub story_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub story_content: Option<StoryContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_content: Option<StoryContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub story_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub story_end: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grep_styles: Option<Vec<GrepStyleRule>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_rule: Option<ColumnRuleSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paragraph_style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap_to_baseline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_cap_lines: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optical_margin_alignment: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_type_features: Option<OpenTypeFeatures>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_columns: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_extend_story: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_pagination_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_binding: Option<TextDataBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated: Option<GeneratedTextFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption_for_id: Option<String>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

impl Default for TextElement {
    fn default() -> Self {
        TextElement {
            id: String::new(),
            page_id: String::new(),
            x: 0.0,
            y: 0.0,
            width: 80.0,
            height: 40.0,
            rotation: 0.0,
            opacity: 1.0,
            z_index: 1,
            locked: false,
            layer_id: None,
            name: None,
            editorial_only: None,
            editorial_locked: None,
            nonprinting: None,
            condition_id: None,
            group_id: None,
            pasteboard: None,
            blend_mode: None,
            reading_order: None,
            reading_article: None,
            decorative: None,
            spot_color: None,
            master_source_id: None,
            is_overridden: None,
            object_style_id: None,
            interactive_field: None,
            text_wrap: None,
            anchor: None,
            shadow: None,
            text: String::new(),
            font_family: "Inter".into(),
            font_size_pt: 10.0,
            line_height: 1.2,
            letter_spacing_pt: 0.0,
            color: default_color(),
            alignment: "left".into(),
            columns: 1,
            column_gutter_mm: 4.0,
            background_color: "transparent".into(),
            border_color: "transparent".into(),
            border_width_mm: 0.0,
            padding_mm: 0.0,
            span_columns: None,
            split_columns: None,
            raw_story_text: None,
            next_frame_id: None,
            prev_frame_id: None,
            story_id: None,
            story_content: None,
            text_content: None,
            story_start: None,
            story_end: None,
            vertical_align: None,
            grep_styles: None,
            column_rule: None,
            paragraph_style_id: None,
            snap_to_baseline: None,
            drop_cap_lines: None,
            optical_margin_alignment: None,
            open_type_features: None,
            balance_columns: None,
            auto_extend_story: None,
            auto_pagination_error: None,
            reading_role: None,
            data_binding: None,
            generated: None,
            caption_for_id: None,
            extra: HashMap::new(),
        }
    }
}

fn default_color() -> String {
    "#000000".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAdjustments {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grayscale: Option<bool>,
    pub black: f64,
    pub white: f64,
    pub gamma: f64,
    pub curve: Vec<Point>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EquationSource {
    pub latex: String,
    pub font_size_pt: f64,
    pub color: String,
    pub display_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PsdLayerMeta {
    pub id: u32,
    pub name: String,
    pub visible: bool,
    pub opacity: f64,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlphaContourSpan {
    pub min_x: f64,
    pub max_x: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageElement {
    pub id: String,
    pub page_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub opacity: f64,
    pub z_index: i32,
    pub locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_locked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonprinting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pasteboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_article: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decorative: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spot_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_overridden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive_field: Option<InteractiveFormField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_wrap: Option<TextWrapSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchoredObjectSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ElementShadow>,

    pub src: std::sync::Arc<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_src: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    pub fit_mode: String,
    pub border_color: String,
    pub border_width_mm: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_point: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adjustments: Option<ImageAdjustments>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equation: Option<EquationSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_dpi: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_psd: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub psd_layers: Option<Vec<PsdLayerMeta>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_psd_layer_ids: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alpha_contour: Option<Vec<AlphaContourSpan>>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeElement {
    pub id: String,
    pub page_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub opacity: f64,
    pub z_index: i32,
    pub locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_locked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonprinting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pasteboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_article: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decorative: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spot_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_overridden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive_field: Option<InteractiveFormField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_wrap: Option<TextWrapSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchoredObjectSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ElementShadow>,

    pub shape_kind: String,
    pub fill_color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_gradient: Option<FillGradient>,
    pub stroke_color: String,
    pub stroke_width_mm: f64,
    pub stroke_dash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoration: Option<VectorDecoration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_pattern: Option<StrokePattern>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableCell {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_span: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col_span: Option<u32>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertical_align: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_header: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableElement {
    pub id: String,
    pub page_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub opacity: f64,
    pub z_index: i32,
    pub locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_locked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonprinting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pasteboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_article: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decorative: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spot_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_overridden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive_field: Option<InteractiveFormField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_wrap: Option<TextWrapSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchoredObjectSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ElementShadow>,

    pub rows: u32,
    pub cols: u32,
    pub cells: Vec<Vec<TableCell>>,
    pub header_row_count: u32,
    pub header_fill_color: String,
    pub header_text_color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate_row_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer_row_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer_fill_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer_text_color: Option<String>,
    pub border_color: String,
    pub border_width_mm: f64,
    pub cell_padding_mm: f64,
    pub font_family: String,
    pub font_size_pt: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_heights_mm: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col_widths_mm: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_row_split: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_sizing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_header_on_overflow: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_footer_on_overflow: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_frame_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_frame_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_story_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_with_next: Option<bool>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BezierNode {
    pub x: f64,
    pub y: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle_in: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle_out: Option<Point>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextOnPathSettings {
    pub text: String,
    pub font_size_pt: f64,
    pub font_family: String,
    pub color: String,
    pub align: String,
    pub start_offset_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VectorPathElement {
    pub id: String,
    pub page_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub opacity: f64,
    pub z_index: i32,
    pub locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editorial_locked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonprinting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pasteboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reading_article: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decorative: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spot_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_overridden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_style_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive_field: Option<InteractiveFormField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_wrap: Option<TextWrapSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchoredObjectSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ElementShadow>,

    pub nodes: Vec<BezierNode>,
    pub closed: bool,
    pub fill_color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_gradient: Option<FillGradient>,
    pub stroke_color: String,
    pub stroke_width_mm: f64,
    pub stroke_cap: String,
    pub stroke_join: String,
    pub stroke_dash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_on_path: Option<TextOnPathSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoration: Option<VectorDecoration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_pattern: Option<StrokePattern>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CanvasElement {
    #[serde(rename = "text")]
    Text(Box<TextElement>),
    #[serde(rename = "image")]
    Image(Box<ImageElement>),
    #[serde(rename = "shape")]
    Shape(Box<ShapeElement>),
    #[serde(rename = "table")]
    Table(Box<TableElement>),
    #[serde(rename = "path")]
    Path(Box<VectorPathElement>),
}

impl From<TextElement> for CanvasElement {
    fn from(el: TextElement) -> Self {
        Self::Text(Box::new(el))
    }
}

impl From<ImageElement> for CanvasElement {
    fn from(el: ImageElement) -> Self {
        Self::Image(Box::new(el))
    }
}

impl From<ShapeElement> for CanvasElement {
    fn from(el: ShapeElement) -> Self {
        Self::Shape(Box::new(el))
    }
}

impl From<TableElement> for CanvasElement {
    fn from(el: TableElement) -> Self {
        Self::Table(Box::new(el))
    }
}

impl From<VectorPathElement> for CanvasElement {
    fn from(el: VectorPathElement) -> Self {
        Self::Path(Box::new(el))
    }
}

impl CanvasElement {
    pub fn id(&self) -> &str {
        match self {
            CanvasElement::Text(e) => &e.id,
            CanvasElement::Image(e) => &e.id,
            CanvasElement::Shape(e) => &e.id,
            CanvasElement::Table(e) => &e.id,
            CanvasElement::Path(e) => &e.id,
        }
    }

    pub fn page_id(&self) -> &str {
        match self {
            CanvasElement::Text(e) => &e.page_id,
            CanvasElement::Image(e) => &e.page_id,
            CanvasElement::Shape(e) => &e.page_id,
            CanvasElement::Table(e) => &e.page_id,
            CanvasElement::Path(e) => &e.page_id,
        }
    }

    pub fn set_page_id(&mut self, new_page_id: String) {
        match self {
            CanvasElement::Text(e) => e.page_id = new_page_id,
            CanvasElement::Image(e) => e.page_id = new_page_id,
            CanvasElement::Shape(e) => e.page_id = new_page_id,
            CanvasElement::Table(e) => e.page_id = new_page_id,
            CanvasElement::Path(e) => e.page_id = new_page_id,
        }
    }

    pub fn element_type(&self) -> &'static str {
        match self {
            CanvasElement::Text(_) => "text",
            CanvasElement::Image(_) => "image",
            CanvasElement::Shape(_) => "shape",
            CanvasElement::Table(_) => "table",
            CanvasElement::Path(_) => "path",
        }
    }

    pub fn x(&self) -> f64 {
        match self {
            CanvasElement::Text(e) => e.x,
            CanvasElement::Image(e) => e.x,
            CanvasElement::Shape(e) => e.x,
            CanvasElement::Table(e) => e.x,
            CanvasElement::Path(e) => e.x,
        }
    }

    pub fn y(&self) -> f64 {
        match self {
            CanvasElement::Text(e) => e.y,
            CanvasElement::Image(e) => e.y,
            CanvasElement::Shape(e) => e.y,
            CanvasElement::Table(e) => e.y,
            CanvasElement::Path(e) => e.y,
        }
    }

    pub fn width(&self) -> f64 {
        match self {
            CanvasElement::Text(e) => e.width,
            CanvasElement::Image(e) => e.width,
            CanvasElement::Shape(e) => e.width,
            CanvasElement::Table(e) => e.width,
            CanvasElement::Path(e) => e.width,
        }
    }

    pub fn height(&self) -> f64 {
        match self {
            CanvasElement::Text(e) => e.height,
            CanvasElement::Image(e) => e.height,
            CanvasElement::Shape(e) => e.height,
            CanvasElement::Table(e) => e.height,
            CanvasElement::Path(e) => e.height,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionSettings {
    pub title: String,
    pub start_number: u32,
    pub numbering: String,
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub id: String,
    pub page_number: u32,
    pub side: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<SectionSettings>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spread {
    pub id: String,
    pub spread_index: i32,
    pub pages: Vec<Page>,
    pub elements: SpreadElements,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_spread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached_master_element_ids: Option<Vec<String>>,
}

/// Share a spread's artwork and stories between snapshots until it is edited.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SpreadElements(Arc<Vec<CanvasElement>>);

impl PartialEq for SpreadElements {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

impl From<Vec<CanvasElement>> for SpreadElements {
    fn from(elements: Vec<CanvasElement>) -> Self {
        Self(Arc::new(elements))
    }
}

impl FromIterator<CanvasElement> for SpreadElements {
    fn from_iter<T: IntoIterator<Item = CanvasElement>>(iter: T) -> Self {
        iter.into_iter().collect::<Vec<_>>().into()
    }
}

impl Deref for SpreadElements {
    type Target = Vec<CanvasElement>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for SpreadElements {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl<'a> IntoIterator for &'a SpreadElements {
    type Item = &'a CanvasElement;
    type IntoIter = std::slice::Iter<'a, CanvasElement>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut SpreadElements {
    type Item = &'a mut CanvasElement;
    type IntoIter = std::slice::IterMut<'a, CanvasElement>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl IntoIterator for SpreadElements {
    type Item = CanvasElement;
    type IntoIter = std::vec::IntoIter<CanvasElement>;

    fn into_iter(self) -> Self::IntoIter {
        Arc::unwrap_or_clone(self.0).into_iter()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MasterSpread {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub pages: Vec<Page>,
    pub elements: Vec<CanvasElement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_master_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontAsset {
    pub family: String,
    pub file_name: String,
    /// The serialized value remains a string. Snapshots and background jobs
    /// share the immutable font payload even if the rest of the project changes.
    pub data: Arc<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variations: Option<HashMap<String, f64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub based_on_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_dash: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_width_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ElementShadow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_wrap: Option<TextWrapSettings>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConditionTag {
    pub id: String,
    pub name: String,
    pub visible: bool,
    pub color_hex: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossReference {
    pub id: String,
    pub target_element_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntry {
    pub id: String,
    pub topic: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtopic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtopics: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub see: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub see_also: Option<Vec<String>>,
    pub page_number: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authority_category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentPin {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unplaced: Option<bool>,
    pub text: String,
    pub author: String,
    pub x: f64,
    pub y: f64,
    pub spread_index: i32,
    pub timestamp: f64,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryRevision {
    pub id: String,
    pub story_id: String,
    pub author: String,
    pub note: String,
    pub created_at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<f64>,
    pub status: String,
    pub before: StoryContent,
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveMeasure {
    pub start_x: f64,
    pub start_y: f64,
    pub current_x: f64,
    pub current_y: f64,
    pub distance_mm: f64,
    pub angle_deg: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub story_revisions: Option<Vec<StoryRevision>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication_error: Option<String>,
    pub settings: DocumentSettings,
    pub spreads: Vec<Spread>,
    pub active_spread_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_element_id: Option<String>,
    pub selected_element_ids: Vec<String>,
    pub active_tool: String,
    pub zoom: f64,
    pub pan_x: f64,
    pub pan_y: f64,
    pub show_guides: bool,
    pub show_bleed: bool,
    pub show_baseline_grid: bool,
    pub snap_to_guides: bool,
    pub display_quality: String,
    pub paragraph_styles: Vec<ParagraphStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character_styles: Option<Vec<CharacterStyle>>,
    pub master_spreads: Vec<MasterSpread>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linking_from_frame_id: Option<String>,
    pub layers: Vec<Layer>,
    pub active_layer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plate_solo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tac_heatmap: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_quick_actions_toolbar: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_reading_order: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_slug_banner: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_styles: Option<Vec<ObjectStyle>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cross_references: Option<Vec<CrossReference>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_entries: Option<Vec<IndexEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditions: Option<Vec<ConditionTag>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comments: Option<Vec<CommentPin>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedded_fonts: Option<Vec<FontAsset>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_measure: Option<ActiveMeasure>,
    #[serde(flatten, default, skip_serializing_if = "HashMap::is_empty")]
    pub extra: HashMap<String, Value>,
}

impl Default for ProjectState {
    fn default() -> Self {
        ProjectState {
            story_revisions: None,
            publication_error: None,
            settings: DocumentSettings::default(),
            spreads: vec![Spread {
                id: "spread-1".into(),
                spread_index: 0,
                pages: vec![Page {
                    id: "page-1".into(),
                    page_number: 1,
                    side: "single".into(),
                    section: None,
                }],
                elements: SpreadElements::default(),
                master_spread_id: None,
                detached_master_element_ids: None,
            }],
            active_spread_index: 0,
            selected_element_id: None,
            selected_element_ids: Vec::new(),
            active_tool: "select".into(),
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            show_guides: true,
            show_bleed: true,
            show_baseline_grid: true,
            snap_to_guides: true,
            display_quality: "typical".into(),
            paragraph_styles: Vec::new(),
            character_styles: Some(Vec::new()),
            master_spreads: Vec::new(),
            linking_from_frame_id: None,
            layers: default_layers(),
            active_layer_id: "layer-1".into(),
            preview_mode: Some(false),
            plate_solo: None,
            tac_heatmap: None,
            show_quick_actions_toolbar: None,
            show_reading_order: None,
            show_slug_banner: None,
            object_styles: Some(Vec::new()),
            cross_references: Some(Vec::new()),
            index_entries: Some(Vec::new()),
            conditions: Some(Vec::new()),
            comments: Some(Vec::new()),
            embedded_fonts: Some(Vec::new()),
            active_measure: None,
            extra: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightIssue {
    pub id: String,
    pub severity: String,
    pub code: String,
    pub message: String,
    pub spread_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_label: Option<String>,
}
