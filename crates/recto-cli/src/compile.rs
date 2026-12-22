use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use recto_core::export::imposition::plan_imposition;
use recto_core::model::defaults::{default_paragraph_styles, initial_editorial_state};
use recto_core::model::types::{CanvasElement, Footnote, Page, PageMargins, ProjectState, Spread};
use recto_core::references::{publication_headings, PublicationHeading};
use recto_export::pdf_export::{export_document_to_pdf_bytes, PdfExportOptions};
use recto_export::pdf_flatten::count_pdf_pages;
use recto_importers::manuscript::{parse_docx_content, parse_markdown_content};
use recto_layout::fonts::FontManager;

use crate::project::{
    sha256_hex, LoadedProject, PublishingWorkspace, MAX_BATCH_BYTES, MAX_EXCHANGE_BYTES, MAX_PAGES,
    MAX_PDF_BYTES,
};
use crate::proof::{render_pdf_page_scaled, visual_diff};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperSpec {
    pub caliper_mm: f64,
    pub gsm: Option<f64>,
    pub finish: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompileRecipe {
    pub manuscript: String,
    pub output: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    #[serde(default = "default_trim_preset")]
    pub preset: String,
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default = "default_pdf_preset")]
    pub pdf_preset: String,
    pub print_resources: Option<String>,
    pub font_family: Option<String>,
    pub paper_spec: Option<PaperSpec>,
    pub pages_per_signature: Option<u32>,
    pub target_signatures: Option<u32>,
    #[serde(default)]
    pub sheet_proof: bool,
    #[serde(default = "default_proof_page")]
    pub proof_page: usize,
    pub previous_pdf: Option<String>,
}

fn default_trim_preset() -> String {
    "trade-paperback-6x9".into()
}
fn default_lang() -> String {
    "en".into()
}
fn default_pdf_preset() -> String {
    "press".into()
}
fn default_proof_page() -> usize {
    1
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageBudget {
    pub manuscript_pages: usize,
    pub delivered_pages: usize,
    pub blank_pages: usize,
    pub signature_size: Option<u32>,
    pub signatures: Option<u32>,
}

pub fn preset_export_options(preset: &str) -> Result<(PdfExportOptions, &'static str), String> {
    match preset {
        "screen" => Ok((
            PdfExportOptions {
                tagged: true,
                compress: true,
                ..Default::default()
            },
            "Compact pages with a reading-order structure tree.",
        )),
        "accessible" => Ok((
            PdfExportOptions {
                accessibility: Some("pdfua1".into()),
                tagged: true,
                compress: true,
                ..Default::default()
            },
            "Semantic headings, lists, notes, images and tables with embedded fonts.",
        )),
        "print" => Ok((
            PdfExportOptions {
                compress: true,
                overprint_black: false,
                ..Default::default()
            },
            "Trim-sized pages for office printers.",
        )),
        "press" => Ok((
            PdfExportOptions {
                compress: true,
                include_bleed: true,
                include_crop_marks: true,
                strict: true,
                ..Default::default()
            },
            "Bleed, crop marks and strict publication checks.",
        )),
        "flattened" => Ok((
            PdfExportOptions {
                transparency: Some("flatten".into()),
                flatten_dpi: 300.0,
                compress: true,
                include_bleed: true,
                strict: true,
                ..Default::default()
            },
            "300 dpi flattened CMYK print candidate.",
        )),
        "pdfx1a" | "pdf/x-1a" | "pdfx1a-2003" => Ok((
            PdfExportOptions {
                press_standard: Some("pdfx1a-2003".into()),
                flatten_dpi: 300.0,
                compress: true,
                include_bleed: true,
                strict: true,
                ..Default::default()
            },
            "Flattened CMYK PDF/X-1a:2003 candidate with embedded ICC v2 output profile.",
        )),
        "pdfx4" | "pdf/x-4" => Ok((
            PdfExportOptions {
                press_standard: Some("pdfx4".into()),
                compress: true,
                include_bleed: true,
                strict: true,
                ..Default::default()
            },
            "Live transparency CMYK PDF/X-4 candidate with embedded output profile.",
        )),
        _ => Err(format!("Unknown PDF preset “{preset}”.")),
    }
}

pub fn signature_budget(
    manuscript_pages: usize,
    pages_per_sig: Option<u32>,
    exact_sigs: Option<u32>,
) -> Result<PageBudget, String> {
    if manuscript_pages == 0 || manuscript_pages > MAX_PAGES {
        return Err("The manuscript exceeds the supported 500-page budget.".into());
    }
    if let Some(sig) = pages_per_sig {
        if ![4, 8, 16, 32].contains(&sig) {
            return Err("Choose a 4, 8, 16, or 32-page signature.".into());
        }
    }
    if exact_sigs.is_some() && pages_per_sig.is_none() {
        return Err("Set pages per signature before specifying a signature count.".into());
    }
    let unit = pages_per_sig.unwrap_or(2) as usize;
    let units = manuscript_pages.div_ceil(unit);
    if let Some(target) = exact_sigs {
        if units != target as usize {
            return Err(format!(
                "The layout needs {units} signatures ({manuscript_pages} manuscript pages). Review the trim or choose a different signature budget."
            ));
        }
    }
    let delivered_pages = units * unit;
    if delivered_pages > MAX_PAGES {
        return Err("Signature padding exceeds the 500-page delivery limit.".into());
    }
    Ok(PageBudget {
        manuscript_pages,
        delivered_pages,
        blank_pages: delivered_pages - manuscript_pages,
        signature_size: pages_per_sig,
        signatures: pages_per_sig.map(|_| units as u32),
    })
}

fn trim_dimensions(preset: &str) -> Result<(&'static str, f64, f64), String> {
    match preset {
        "trade-paperback-6x9" | "Book-Trade-6x9" => Ok(("Book-Trade-6x9", 152.4, 228.6)),
        "digest-5.5x8.5" | "Digest-5.5x8.5" => Ok(("Digest-5.5x8.5", 139.7, 215.9)),
        "A4" => Ok(("A4", 210.0, 297.0)),
        "US-Letter" => Ok(("US-Letter", 215.9, 279.4)),
        "Zine-A5" => Ok(("Zine-A5", 148.0, 210.0)),
        _ => Err(format!("Unsupported manuscript trim preset “{preset}”.")),
    }
}

pub struct ComposedEdition {
    pub state: ProjectState,
    pub budget: PageBudget,
    pub headings: Vec<PublicationHeading>,
    pub title: String,
    pub source_revision: String,
    pub resource_revision: Option<String>,
    pub words: usize,
    pub font_family: String,
    pub warnings: Vec<String>,
}

pub fn prepare_manuscript_layout(
    workspace: &PublishingWorkspace,
    recipe: &CompileRecipe,
) -> Result<ComposedEdition, String> {
    let (source_bytes, source_revision) = workspace.read_bytes(
        &recipe.manuscript,
        Some(&[".md", ".docx"]),
        MAX_EXCHANGE_BYTES,
    )?;
    let ingested = if recipe.manuscript.to_ascii_lowercase().ends_with(".docx") {
        parse_docx_content(&source_bytes)?
    } else {
        let md = std::str::from_utf8(&source_bytes)
            .map_err(|_| "Markdown manuscript must be valid UTF-8.".to_string())?;
        parse_markdown_content(md)
    };
    if ingested.formatted_text.trim().is_empty() {
        return Err("The manuscript has no readable text.".into());
    }
    if ingested.notes.iter().any(|n| n.kind == "endnote") {
        return Err(
            "Convert DOCX endnotes to footnotes or place an endnote list in Recto before compiling."
                .into(),
        );
    }

    let resources: Option<LoadedProject> = match recipe.print_resources.as_deref() {
        Some(path) => Some(workspace.load_project(path, None)?),
        None => None,
    };
    let embedded_fonts = resources
        .as_ref()
        .and_then(|r| r.source.embedded_fonts.clone())
        .unwrap_or_default();

    let requested_font = recipe
        .font_family
        .clone()
        .or_else(|| embedded_fonts.first().map(|f| f.family.clone()))
        .unwrap_or_else(|| "Times".to_string());
    if requested_font != "Times" && !embedded_fonts.iter().any(|f| f.family == requested_font) {
        return Err("Choose Times or an exact embedded font family from printResources.".into());
    }
    if recipe.pdf_preset.starts_with("pdfx") {
        let has_cm = resources
            .as_ref()
            .and_then(|r| r.source.settings.color_management.as_ref())
            .is_some_and(|c| c.convert_pdf);
        if !has_cm || !embedded_fonts.iter().any(|f| f.family == requested_font) {
            return Err("PDF/X candidates require a Recto printResources project with an output ICC profile and the selected embedded font.".into());
        }
    }

    let first_h1 = ingested
        .content
        .paragraphs
        .iter()
        .find(|p| {
            matches!(
                p.style_id.as_deref(),
                Some("style-chapter" | "style-h1" | "style-title")
            )
        })
        .map(|p| p.runs.iter().map(|r| r.text.as_str()).collect::<String>());
    let fallback_name = recipe
        .manuscript
        .rsplit('/')
        .next()
        .unwrap_or(&recipe.manuscript)
        .trim_end_matches(".docx")
        .trim_end_matches(".md")
        .to_string();
    let title = recipe
        .title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| first_h1.filter(|s| !s.trim().is_empty()))
        .unwrap_or(fallback_name);
    let title: String = title.chars().take(200).collect();

    let (_trim_name, page_w, page_h) = trim_dimensions(&recipe.preset)?;
    let margins = PageMargins {
        top_mm: 19.0,
        bottom_mm: 19.0,
        inside_mm: 21.0,
        outside_mm: 17.0,
    };

    let mut styles = default_paragraph_styles();
    for s in &mut styles {
        s.font_family = requested_font.clone();
        s.snap_to_baseline = false;
        s.drop_cap_lines = Some(0);
        s.letter_spacing_pt = 0.0;
        s.grep_styles = None;
        s.open_type_features = None;
        s.font_size_pt = match s.id.as_str() {
            "style-title" => 22.0,
            "style-h1" | "style-chapter" => 17.0,
            "style-h2" | "style-subhead" => 13.0,
            "style-pullquote" => 11.0,
            "style-caption" => 9.0,
            _ => 11.0,
        };
        s.line_height = 1.4;
        s.keep_with_next = Some(matches!(
            s.id.as_str(),
            "style-title" | "style-h1" | "style-chapter" | "style-h2"
        ));
        s.orphan_lines = Some(2);
        s.widow_lines = Some(2);
    }

    let fonts = FontManager::new();
    fonts.restore_fonts(&embedded_fonts);

    let mut state = initial_editorial_state();
    state.spreads.clear();
    state.master_spreads.clear();
    state.paragraph_styles = styles;
    state.embedded_fonts = if embedded_fonts.is_empty() {
        None
    } else {
        Some(embedded_fonts)
    };
    state.selected_element_id = None;
    state.selected_element_ids.clear();
    state.active_spread_index = 0;
    state.settings.preset = recipe.preset.as_str().into();
    state.settings.width_mm = page_w;
    state.settings.height_mm = page_h;
    state.settings.title = title.clone();
    state.settings.author = recipe.author.clone();
    state.settings.identifier = Some(format!("urn:sha256:{source_revision}"));
    state.settings.language = Some(recipe.language.clone());
    state.settings.margins = margins.clone();
    state.settings.column_count = 1;
    state.settings.facing_pages = true;
    state.settings.baseline_grid.enabled = false;
    state.settings.color_management = resources
        .as_ref()
        .and_then(|r| r.source.settings.color_management.clone());
    state.settings.footnotes = ingested
        .notes
        .iter()
        .enumerate()
        .map(|(i, n)| Footnote {
            id: n.id.clone(),
            number: (i + 1) as u32,
            text: n.text.clone(),
            kind: Some(n.kind.clone()),
            anchor_version: Some(1),
            element_id: Some("compiled-body-1".into()),
            page_id: Some("compiled-page-1".into()),
        })
        .collect();

    recto_layout::story_layout::paginate_manuscript(
        &mut state,
        &ingested.content,
        &requested_font,
        &fonts,
        MAX_PAGES,
    )?;

    let manuscript_pages = state.spreads.len();
    let budget = signature_budget(
        manuscript_pages,
        recipe.pages_per_signature,
        recipe.target_signatures,
    )?;
    for n in (manuscript_pages + 1)..=budget.delivered_pages {
        state.spreads.push(Spread {
            id: format!("compiled-spread-{n}"),
            spread_index: (n - 1) as i32,
            master_spread_id: None,
            detached_master_element_ids: None,
            pages: vec![Page {
                id: format!("compiled-page-{n}"),
                page_number: n as u32,
                side: if n % 2 == 1 { "right" } else { "left" }.into(),
                section: None,
            }],
            elements: Default::default(),
        });
    }

    let headings = publication_headings(&state);
    Ok(ComposedEdition {
        state,
        budget,
        headings,
        title,
        source_revision,
        resource_revision: resources.map(|r| r.revision),
        words: ingested.word_count,
        font_family: requested_font,
        warnings: ingested.warnings,
    })
}

fn spine_estimate_json(recipe: &CompileRecipe, delivered_pages: usize) -> Value {
    let Some(ref paper) = recipe.paper_spec else {
        return Value::Null;
    };
    let leaves = delivered_pages as f64 / 2.0;
    let text_block = ((leaves * paper.caliper_mm) * 1000.0).round() / 1000.0;
    json!({
        "paper": { "caliperMm": paper.caliper_mm, "gsm": paper.gsm, "finish": paper.finish },
        "leaves": leaves,
        "textBlockMm": text_block,
    })
}

pub fn plan_publication(
    workspace: &PublishingWorkspace,
    recipe: &CompileRecipe,
) -> Result<Value, String> {
    let comp = prepare_manuscript_layout(workspace, recipe)?;
    let (_, desc) = preset_export_options(&recipe.pdf_preset)?;
    Ok(json!({
        "title": comp.title,
        "sourceRevision": comp.source_revision,
        "resourceRevision": comp.resource_revision,
        "words": comp.words,
        "fontFamily": comp.font_family,
        "warnings": comp.warnings,
        "budget": comp.budget,
        "trimMm": [comp.state.settings.width_mm, comp.state.settings.height_mm],
        "headings": comp.headings.iter().take(50).map(|h| json!({
            "title": h.title, "level": h.level, "pageNumber": h.page_number
        })).collect::<Vec<_>>(),
        "headingCount": comp.headings.len(),
        "spine": spine_estimate_json(recipe, comp.budget.delivered_pages),
        "outputPreset": recipe.pdf_preset,
        "presetDescription": desc,
        "printerApprovalRequired": true,
    }))
}

pub fn compile_publication(
    workspace: &PublishingWorkspace,
    recipe: &CompileRecipe,
) -> Result<(Value, Value, Vec<u8>), String> {
    let output_dir = recipe
        .output
        .as_deref()
        .ok_or("Compile recipe requires an output directory.")?;
    workspace.check_output(output_dir, None)?;
    if recipe.sheet_proof && recipe.pages_per_signature.is_none() {
        return Err("Set pages per signature before exporting a sheet proof.".into());
    }
    let baseline = match recipe.previous_pdf.as_deref() {
        Some(prev) => Some(workspace.read_bytes(prev, Some(&[".pdf"]), MAX_PDF_BYTES)?),
        None => None,
    };

    let comp = prepare_manuscript_layout(workspace, recipe)?;
    if recipe.proof_page == 0 || recipe.proof_page > comp.budget.manuscript_pages {
        return Err("Choose a proof page containing manuscript content.".into());
    }
    let (mut opts, _) = preset_export_options(&recipe.pdf_preset)?;
    opts.strict = true;
    opts.include_slug_text = false;

    let fonts = FontManager::new();
    fonts.restore_fonts(comp.state.embedded_fonts.as_deref().unwrap_or(&[]));
    let pdf_res = export_document_to_pdf_bytes(&comp.state, &opts, &fonts)?;
    if pdf_res.bytes.len() > MAX_PDF_BYTES {
        return Err("The compiled PDF exceeds the 64 MiB output limit.".into());
    }
    let verified_pages = count_pdf_pages(pdf_res.bytes.clone())?;
    if verified_pages != comp.budget.delivered_pages {
        return Err("The compiled PDF page count does not match its publication plan.".into());
    }
    let proof = render_pdf_page_scaled(&pdf_res.bytes, recipe.proof_page, 960)?;

    let edition_bytes = serde_json::to_vec(&comp.state).map_err(|e| e.to_string())?;
    let mut files: Vec<(&str, Vec<u8>)> = vec![
        ("interior.pdf", pdf_res.bytes.clone()),
        ("edition.recto", edition_bytes),
        ("proof.png", proof.png.clone()),
    ];

    let mut comparison = Value::Null;
    if let Some((prev_bytes, prev_rev)) = baseline {
        let before_proof = render_pdf_page_scaled(&prev_bytes, recipe.proof_page, 960)?;
        files.push(("proof-before.png", before_proof.png.clone()));
        let diff = visual_diff(&before_proof, &proof)?;
        if diff.comparable {
            files.push(("proof-diff.png", diff.png));
        }
        comparison = json!({
            "comparable": diff.comparable,
            "changedPixels": if diff.comparable { Some(diff.changed_pixels) } else { None },
            "previousRevision": prev_rev,
        });
    }

    if let Some(sig) = recipe.pages_per_signature {
        if let Some(plan) = plan_imposition(comp.budget.manuscript_pages as u32, 1, sig) {
            let sides: Vec<Value> = (0..plan.side_count())
                .filter_map(|i| plan.side(i))
                .map(|s| {
                    json!({
                        "sheet": s.sheet,
                        "back": s.back,
                        "signature": s.signature,
                        "panels": s.panels,
                    })
                })
                .collect();
            let sig_json = serde_json::to_vec_pretty(&json!({
                "manuscriptPages": comp.budget.manuscript_pages,
                "deliveredPages": comp.budget.delivered_pages,
                "signatureSize": sig,
                "sheets": plan.sheets,
                "widthMm": comp.state.settings.width_mm * 2.0,
                "heightMm": comp.state.settings.height_mm,
                "sheetSides": sides,
                "requiresPrinterSheetAndCreepApproval": true,
            }))
            .map_err(|e| e.to_string())?;
            files.push(("signature-plan.json", sig_json));
            if recipe.sheet_proof {
                let mut sheet_opts = opts.clone();
                sheet_opts.booklet = Some("saddle-stitch".into());
                sheet_opts.include_crop_marks = true;
                let imp_pdf = export_document_to_pdf_bytes(&comp.state, &sheet_opts, &fonts)?;
                if imp_pdf.bytes.len() > MAX_PDF_BYTES {
                    return Err("The imposed sheet proof exceeds the 64 MiB output limit.".into());
                }
                files.push(("signature-sheets-proof.pdf", imp_pdf.bytes));
            }
        }
    }

    let mut all_warnings = comp.warnings;
    all_warnings.extend(pdf_res.warnings);
    let report = json!({
        "title": comp.title,
        "sourceRevision": comp.source_revision,
        "resourceRevision": comp.resource_revision,
        "words": comp.words,
        "fontFamily": comp.font_family,
        "proofPage": recipe.proof_page,
        "comparison": comparison,
        "pageBudget": comp.budget,
        "trimMm": [comp.state.settings.width_mm, comp.state.settings.height_mm],
        "spine": spine_estimate_json(recipe, comp.budget.delivered_pages),
        "headings": comp.headings.iter().map(|h| json!({
            "title": h.title, "level": h.level, "pageNumber": h.page_number
        })).collect::<Vec<_>>(),
        "outputPreset": recipe.pdf_preset,
        "checks": ["Strict Recto export", "Reparsed PDF page count matches the edition"],
        "printerApprovalRequired": true,
        "independentlyCertified": false,
        "warnings": all_warnings,
    });
    let handoff = json!({
        "title": comp.title,
        "author": comp.state.settings.author,
        "trimMm": [comp.state.settings.width_mm, comp.state.settings.height_mm],
        "interior": {
            "file": "interior.pdf",
            "sha256": sha256_hex(&pdf_res.bytes),
            "pages": comp.budget.delivered_pages,
            "order": "reader",
        },
        "trailingBlankPages": comp.budget.blank_pages,
        "pagesPerSignature": comp.budget.signature_size,
        "spine": spine_estimate_json(recipe, comp.budget.delivered_pages),
        "requestedPdfPreset": recipe.pdf_preset,
        "independentValidation": "pending",
    });

    files.push((
        "report.json",
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    ));
    files.push((
        "printer-handoff.json",
        serde_json::to_vec_pretty(&handoff).map_err(|e| e.to_string())?,
    ));

    let total_size: usize = files.iter().map(|(_, b)| b.len()).sum();
    if total_size > MAX_BATCH_BYTES {
        return Err("The edition package exceeds 128 MiB.".into());
    }
    let (_, latest_rev) = workspace.read_bytes(
        &recipe.manuscript,
        Some(&[".md", ".docx"]),
        MAX_EXCHANGE_BYTES,
    )?;
    if latest_rev != comp.source_revision {
        return Err("The manuscript changed during compilation. Run the compiler again.".into());
    }

    let outputs = workspace.write_batch(output_dir, &files)?;
    Ok((report, outputs, proof.png))
}

pub fn idml_handoff_findings(state: &ProjectState) -> Vec<Value> {
    let mut out: Vec<_> = recto_export::idml_export::idml_style_review(state)
        .into_iter()
        .map(|message| json!({"severity":"review","message":message}))
        .collect();
    for (si, sp) in state.spreads.iter().enumerate() {
        for el in &sp.elements {
            match el {
                CanvasElement::Shape(s) => {
                    if s.fill_gradient.is_some() || s.decoration.is_some() || s.spot_color.is_some()
                    {
                        out.push(json!({
                            "spread": si + 1,
                            "elementId": s.id,
                            "severity": "review",
                            "message": "Gradients, vector decorations, and spot inks require swatch verification after IDML import."
                        }));
                    }
                }
                CanvasElement::Path(p) => {
                    if p.fill_gradient.is_some() || p.decoration.is_some() {
                        out.push(json!({
                            "spread": si + 1,
                            "elementId": p.id,
                            "severity": "review",
                            "message": "Complex path fills are exported as simplified swatches in IDML."
                        }));
                    }
                }
                CanvasElement::Image(img) => {
                    use recto_export::idml_export::{image_source, ImageSource};
                    let message = match image_source(&img.src) {
                        ImageSource::Embedded(..) => continue,
                        ImageSource::External(_) => {
                            "External image link is not packaged. Verify the file before delivery."
                        }
                        ImageSource::Invalid(reason) => reason,
                    };
                    out.push(json!({"spread":si+1,"elementId":img.id,"severity":"warning","message":message}));
                }
                CanvasElement::Table(table) => {
                    if let Some(issue) = recto_export::idml_export::table_issue(table) {
                        out.push(json!({
                        "spread": si + 1,
                        "elementId": table.id,
                        "severity": "warning",
                        "message": format!("Table omitted from IDML. {issue}.")
                        }));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idml_image_findings_distinguish_missing_and_bad_data() {
        let mut state = initial_editorial_state();
        state.spreads.truncate(1);
        state.spreads[0].elements = ["/missing/image.png", "data:image/png;base64,!!!!", ""]
            .into_iter()
            .enumerate()
            .map(|(i, src)| {
                recto_core::model::types::ImageElement {
                    id: i.to_string(),
                    src: src.into(),
                    ..Default::default()
                }
                .into()
            })
            .collect();
        let findings = idml_handoff_findings(&state);
        assert_eq!(findings.len(), 3);
        for (item, label) in findings.iter().zip(["External", "Unreadable", "Missing"]) {
            assert!(item["message"].as_str().unwrap().contains(label));
        }
        let report = recto_export::idml_export::idml_handoff(&state).unwrap();
        assert_eq!((report.external_links, report.image_issues.len()), (1, 2));
    }
    #[test]
    fn idml_handoff_warns_for_each_skipped_table() {
        let mut state = initial_editorial_state();
        state.spreads.truncate(1);
        state.spreads[0].elements = ["first", "second"]
            .into_iter()
            .map(|id| {
                recto_core::model::types::TableElement {
                    id: id.into(),
                    ..Default::default()
                }
                .into()
            })
            .collect();
        state.spreads[0].elements.push(
            recto_core::model::types::TableElement {
                id: "supported".into(),
                rows: 1,
                cols: 1,
                width: 10.,
                height: 10.,
                cells: vec![vec![Default::default()]],
                ..Default::default()
            }
            .into(),
        );
        let findings = idml_handoff_findings(&state);
        assert_eq!(findings.len(), 2);
        for (finding, id) in findings.iter().zip(["first", "second"]) {
            assert_eq!(finding["elementId"], id);
            assert_eq!(finding["spread"], 1);
            assert_eq!(finding["severity"], "warning");
        }
    }
}
