use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read, Write};
use std::path::Path;

use recto_core::appearance::{parse_appearance, Appearance};
use recto_core::book::{assemble_book, read_book_archive, RectoBook};
use recto_core::data_merge::{parse_dataset, substitute_element_tokens, substitute_tokens};
use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::types::{CanvasElement, ProjectState};
use recto_core::preflight::run_editor_preflight;
use recto_core::references::publication_headings;
use recto_core::story::story_text;
use recto_core::translation::{
    apply_xliff_exchange, translation_catalog, write_translation_exchange,
};
use recto_export::epub::{generate_epub_bytes, EpubExportOptions};
use recto_export::idml_export::export_document_to_idml_bytes;
use recto_export::package::export_print_package_zip;
use recto_export::pdf_export::{export_document_to_pdf_bytes, PdfExportOptions};
use recto_importers::idml::parse_idml_package;
use recto_importers::scribus::parse_scribus_document;
use recto_layout::fonts::FontManager;
use serde::{Serialize, Serializer};
use serde_json::{json, Value};

use crate::compile::{
    compile_publication, idml_handoff_findings, plan_publication, preset_export_options,
    CompileRecipe,
};
use crate::imposition;
use crate::plans::{propose_document_changes, propose_story_change, resolve_story, DraftPlans};
use crate::project::{
    inspect_workspace, validate_project_bytes, LoadedProject, PublishingWorkspace, MAX_BATCH_BYTES,
    MAX_DATASET_BYTES, MAX_EXCHANGE_BYTES, MAX_PDF_BYTES, MAX_PROOF_IMAGE_BYTES, MAX_RECORDS,
};
use crate::proof::{
    inspect_delivery_pdf, locate_pdf_text, match_proof_pages, render_pdf_page_scaled,
    render_pdf_region, render_publication_proof, scan_pdf_pages, visual_diff,
};

pub const PROTOCOL_VERSION: &str = "2024-11-05";
const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

fn encode_base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn descriptors(writable: bool) -> Vec<Value> {
    let ro = |read_only: bool| json!({ "readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": false });
    let mut list = vec![
        imposition::descriptor(),
        json!({
            "name": "recto_inspect_workspace_project",
            "description": "Inspect page counts, spread IDs, and the current SHA-256 revision of a .recto or .json publication.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["project"], "additionalProperties": false,
                "properties": {
                    "project": { "type": "string", "minLength": 1, "maxLength": 1024 },
                    "revision": { "type": "string", "minLength": 64, "maxLength": 64 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 30 }
                }
            }
        }),
        json!({
            "name": "recto_inspect_publication",
            "description": "List spreads, pages, styles, layers, editions, and headings with the current revision.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["project"], "additionalProperties": false,
                "properties": {
                    "project": { "type": "string" }, "revision": { "type": "string" },
                    "offset": { "type": "integer", "default": 0 }, "limit": { "type": "integer", "default": 30 }
                }
            }
        }),
        json!({
            "name": "recto_inspect_delivery_pdf",
            "description": "Audit page geometry boxes, embedded fonts, structure tagging, and print intent of a workspace PDF.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["pdf"], "additionalProperties": false,
                "properties": { "pdf": { "type": "string" }, "offset": { "type": "integer", "default": 0 }, "limit": { "type": "integer", "default": 30 } }
            }
        }),
        json!({
            "name": "recto_compare_pdf_proofs",
            "description": "Compare two workspace PDF pages visually and return a pixel diff PNG.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["before", "after"], "additionalProperties": false,
                "properties": {
                    "before": { "type": "string" }, "after": { "type": "string" },
                    "beforePage": { "type": "integer", "default": 1 }, "afterPage": { "type": "integer", "default": 1 }
                }
            }
        }),
        json!({
            "name": "recto_review_pdf_editions",
            "description": "Match unique pages across two local PDFs, detecting moves and edits.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["before", "after"], "additionalProperties": false,
                "properties": { "before": { "type": "string" }, "after": { "type": "string" }, "offset": { "type": "integer", "default": 0 }, "limit": { "type": "integer", "default": 30 } }
            }
        }),
        json!({
            "name": "recto_review_publication_change",
            "description": "Compare a staged draft plan against its saved source publication by page ID.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["planId"], "additionalProperties": false,
                "properties": { "planId": { "type": "string" }, "offset": { "type": "integer", "default": 0 }, "limit": { "type": "integer", "default": 8 }, "preview": { "type": "boolean", "default": true } }
            }
        }),
        json!({
            "name": "recto_locate_pdf_text",
            "description": "Locate text in a saved PDF, returning normalized bounds and a highlighted PNG.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["pdf", "quote"], "additionalProperties": false,
                "properties": {
                    "pdf": { "type": "string" }, "quote": { "type": "string" },
                    "matchCase": { "type": "boolean", "default": false },
                    "startPage": { "type": "integer", "default": 1 }, "pageLimit": { "type": "integer", "default": 12 }
                }
            }
        }),
        json!({
            "name": "recto_render_pdf_region",
            "description": "Render a cropped high-DPI PNG of a normalized PDF page region.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["pdf", "page", "bounds"], "additionalProperties": false,
                "properties": { "pdf": { "type": "string" }, "page": { "type": "integer" }, "bounds": { "type": "object" }, "revision": { "type": "string" }, "maxEdge": { "type": "integer", "default": 1200 } }
            }
        }),
        json!({
            "name": "recto_verify_pdf_proof_regions",
            "description": "Compare named visual check regions between an approved PDF and a current PDF.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "additionalProperties": true }
        }),
        json!({
            "name": "recto_run_proof_contract",
            "description": "Replay saved visual checks in a .rectoproof contract against a current PDF.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "additionalProperties": true }
        }),
        json!({
            "name": "recto_render_preview_image",
            "description": "Render a PNG proof of a saved publication page/spread or staged draft plan.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "additionalProperties": false,
                "properties": { "project": { "type": "string" }, "revision": { "type": "string" }, "planId": { "type": "string" }, "page": { "type": "integer" }, "spread": { "type": "integer" }, "maxEdge": { "type": "integer", "default": 1200 } }
            }
        }),
        json!({
            "name": "recto_view_shared_canvas",
            "description": "Load a shared Recto desktop PNG canvas snapshot from the workspace.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["canvas"], "additionalProperties": false, "properties": { "canvas": { "type": "string" } } }
        }),
        json!({
            "name": "recto_read_spread",
            "description": "Inspect frames and positions (mm) on a physical page or spread.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "additionalProperties": false,
                "properties": { "project": { "type": "string" }, "revision": { "type": "string" }, "planId": { "type": "string" }, "page": { "type": "integer" }, "spread": { "type": "integer" }, "offset": { "type": "integer", "default": 0 }, "limit": { "type": "integer", "default": 30 } }
            }
        }),
        json!({
            "name": "recto_read_story",
            "description": "Read a bounded UTF-16 range of a story along with protected footnote/reference/index markers.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["frameId"], "additionalProperties": false,
                "properties": { "project": { "type": "string" }, "revision": { "type": "string" }, "planId": { "type": "string" }, "frameId": { "type": "string" }, "start": { "type": "integer", "default": 0 }, "length": { "type": "integer", "default": 3000 } }
            }
        }),
        json!({
            "name": "recto_run_preflight",
            "description": "Execute pure-Rust prepress preflight and preset checks.",
            "annotations": ro(true),
            "inputSchema": {
                "type": "object", "required": ["project"], "additionalProperties": false,
                "properties": { "project": { "type": "string" }, "revision": { "type": "string" }, "preset": { "type": "string", "default": "press" }, "offset": { "type": "integer", "default": 0 }, "limit": { "type": "integer", "default": 30 } }
            }
        }),
        json!({
            "name": "recto_preview_story_edit",
            "description": "Stage a protected story text replacement or tracking edit.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["project", "revision", "frameId", "change"], "additionalProperties": true }
        }),
        json!({
            "name": "recto_preview_translation",
            "description": "Preview applying a Recto XLIFF 2.0 translation file to a publication.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["project", "revision", "exchange"], "additionalProperties": true }
        }),
        json!({
            "name": "recto_preview_layout_edit",
            "description": "Stage geometry, styling, frame placement, layer, edition, or table changes as a preview plan.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["project", "revision", "changes"], "additionalProperties": true }
        }),
        json!({
            "name": "recto_appearance",
            "description": "Inspect the default Recto appearance profile or a saved .rectoappearance file.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "additionalProperties": false, "properties": { "profile": { "type": "string" } } }
        }),
        json!({
            "name": "recto_inspect_book",
            "description": "Inspect chapters and page numbering from a .rectobook archive.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["book"], "additionalProperties": false, "properties": { "book": { "type": "string" }, "revision": { "type": "string" } } }
        }),
        json!({
            "name": "recto_check_idml_handoff",
            "description": "Audit gradients, decorations, spot inks, and links prior to IDML export.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["project"], "additionalProperties": false, "properties": { "project": { "type": "string" }, "revision": { "type": "string" }, "offset": { "type": "integer", "default": 0 }, "limit": { "type": "integer", "default": 30 } } }
        }),
        json!({
            "name": "recto_compare_book_proof",
            "description": "Compare assembled book chapters against a saved .rectobook archive revision.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["book"], "additionalProperties": true }
        }),
        json!({
            "name": "recto_render_book_proof_page",
            "description": "Render a PNG proof page from an assembled .rectobook archive.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "required": ["book", "page"], "additionalProperties": true }
        }),
        json!({
            "name": "recto_available_features",
            "description": "Report available pure-Rust headless tools and editor capabilities.",
            "annotations": ro(true),
            "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} }
        }),
    ];

    if writable {
        for (name, desc) in [
            (
                "recto_compile_publication",
                "Compile a Markdown/DOCX recipe into an editable book, strict PDF, and PNG proof.",
            ),
            (
                "recto_save_proof_contract",
                "Save validated proof region checks into a .rectoproof contract.",
            ),
            (
                "recto_export_imposition_proof",
                "Export an imposed printer-order proof PDF from a saved publication.",
            ),
            (
                "recto_export_book_package",
                "Export an assembled book print package ZIP (PDF, IDML, instructions).",
            ),
            (
                "recto_offer_desktop_proposal",
                "Write a staged draft as a .rectoproposal for review in Recto Desktop.",
            ),
            (
                "recto_compile_book",
                "Assemble and export a .rectobook archive as a strict PDF.",
            ),
            (
                "recto_save_appearance",
                "Create or update a .rectoappearance profile in the workspace.",
            ),
            (
                "recto_save_draft",
                "Save a staged preview plan to a new .recto file.",
            ),
            (
                "recto_create_publication",
                "Create a new blank editable .recto publication.",
            ),
            (
                "recto_import_publication",
                "Convert an IDML package or Scribus .sla/.sla.gz into a new .recto file.",
            ),
            (
                "recto_compile_pdf",
                "Export a saved publication to a strict PDF using a preset.",
            ),
            (
                "recto_render_batch",
                "Merge a CSV/JSON dataset against a .recto template into strict PDFs.",
            ),
            (
                "recto_export_publication",
                "Export EPUB 3, fixed-layout EPUB, IDML, or XLIFF 2.0 to a new file.",
            ),
        ] {
            list.push(json!({
                "name": name,
                "description": desc,
                "annotations": ro(false),
                "inputSchema": { "type": "object", "additionalProperties": true }
            }));
        }
    }
    list
}

fn load_review_source(
    workspace: &PublishingWorkspace,
    plans: &mut DraftPlans,
    args: &Value,
) -> Result<(LoadedProject, bool), String> {
    if let Some(pid) = args.get("planId").and_then(Value::as_str) {
        let (loaded, _) = plans.preview(workspace, pid)?;
        return Ok((loaded, true));
    }
    let proj = args
        .get("project")
        .and_then(Value::as_str)
        .ok_or("Provide either project or planId.")?;
    let rev = args.get("revision").and_then(Value::as_str);
    Ok((workspace.load_project(proj, rev)?, false))
}

fn parse_bounds(v: &Value) -> Result<[f64; 4], String> {
    let l = v
        .get("left")
        .and_then(Value::as_f64)
        .ok_or("Missing bounds.left")?;
    let t = v
        .get("top")
        .and_then(Value::as_f64)
        .ok_or("Missing bounds.top")?;
    let r = v
        .get("right")
        .and_then(Value::as_f64)
        .ok_or("Missing bounds.right")?;
    let b = v
        .get("bottom")
        .and_then(Value::as_f64)
        .ok_or("Missing bounds.bottom")?;
    Ok([l, t, r, b])
}

fn run_book_archive_assemble(
    workspace: &PublishingWorkspace,
    book_path: &str,
    expected_rev: Option<&str>,
) -> Result<(ProjectState, String, Value), String> {
    let (bytes, rev) =
        workspace.read_bytes(book_path, Some(&[".rectobook", ".json"]), MAX_BATCH_BYTES)?;
    if expected_rev.is_some_and(|e| e != rev) {
        return Err("The book archive changed. Read it again.".into());
    }
    let txt = std::str::from_utf8(&bytes).map_err(|_| "Book archive must be valid UTF-8.")?;
    let archive = read_book_archive(txt, &|ch| {
        validate_project_bytes(ch.as_bytes()).map_err(|e| e.to_string())
    })?;
    let mut map = HashMap::new();
    let mut chapters_meta = Vec::new();
    for ch in &archive.chapters {
        map.insert(ch.id.clone(), ch.state.clone());
        chapters_meta.push(recto_core::book::BookChapter {
            id: ch.id.clone(),
            file_path: ch.name.clone(),
            title: ch.state.settings.title.clone(),
            force_recto_opening: ch.recto,
            start_page_number: 1,
            page_count: ch.state.spreads.iter().map(|s| s.pages.len() as u32).sum(),
        });
    }
    let mut book_def = RectoBook {
        title: archive.title.clone(),
        style_source_chapter_id: archive
            .chapters
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_default(),
        references: archive.references.clone(),
        chapters: chapters_meta,
    };
    let assembled = assemble_book(&mut book_def, &map)?;
    let page_count: usize = assembled.spreads.iter().map(|s| s.pages.len()).sum();
    let report = json!({
        "title": book_def.title,
        "pageCount": page_count,
        "chapters": book_def.chapters,
        "referenceCount": book_def.references.len(),
    });
    Ok((assembled, rev, report))
}

fn dispatch_tool(
    name: &str,
    args: &Value,
    workspace: &PublishingWorkspace,
    plans: &mut DraftPlans,
) -> Result<(Value, Vec<Vec<u8>>), String> {
    let mut images: Vec<Vec<u8>> = Vec::new();
    let report = match name {
        imposition::TOOL => imposition::run(args)?,
        "recto_available_features" => json!({
            "mode": if workspace.writable { "drafts-and-exports" } else { "read-only" },
            "runtime": "100% pure Rust (no Node, no Chromium, no WASM)",
            "tools": descriptors(workspace.writable).into_iter().filter_map(|d| d["name"].as_str().map(str::to_string)).collect::<Vec<_>>(),
        }),
        "recto_inspect_workspace_project" => {
            let path = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Specify a project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let off = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let lim = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 50) as usize;
            inspect_workspace(&workspace.root, path, rev, off, lim)?
        }
        "recto_inspect_publication" => {
            let proj_path = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let loaded = workspace.load_project(proj_path, rev)?;
            let off = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let lim = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 50) as usize;
            let st = &loaded.source;
            let total_pages: usize = st.spreads.iter().map(|s| s.pages.len()).sum();
            let spreads: Vec<Value> = st
                .spreads
                .iter()
                .enumerate()
                .skip(off)
                .take(lim)
                .map(|(i, sp)| {
                    json!({
                        "number": i + 1, "id": sp.id,
                        "pages": sp.pages.iter().map(|p| json!({"id": p.id, "number": p.page_number})).collect::<Vec<_>>(),
                    })
                })
                .collect();
            let headings = publication_headings(st);
            json!({
                "revision": loaded.revision,
                "title": st.settings.title,
                "language": st.settings.language,
                "trimMm": [st.settings.width_mm, st.settings.height_mm],
                "pageCount": total_pages,
                "totalSpreads": st.spreads.len(),
                "spreads": spreads,
                "nextOffset": (off + spreads.len() < st.spreads.len()).then_some(off + spreads.len()),
                "activeSpread": st.active_spread_index + 1,
                "headings": headings.iter().take(30).collect::<Vec<_>>(),
                "headingCount": headings.len(),
            })
        }
        "recto_inspect_delivery_pdf" => {
            let pdf_path = args
                .get("pdf")
                .and_then(Value::as_str)
                .ok_or("Missing pdf.")?;
            let (bytes, sha) = workspace.read_bytes(pdf_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            let off = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let lim = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 50) as usize;
            let mut val = inspect_delivery_pdf(&bytes, off, lim)?;
            val["sha256"] = json!(sha);
            val
        }
        "recto_compare_pdf_proofs" => {
            let b_path = args
                .get("before")
                .and_then(Value::as_str)
                .ok_or("Missing before.")?;
            let a_path = args
                .get("after")
                .and_then(Value::as_str)
                .ok_or("Missing after.")?;
            let bp = args.get("beforePage").and_then(Value::as_u64).unwrap_or(1) as usize;
            let ap = args.get("afterPage").and_then(Value::as_u64).unwrap_or(1) as usize;
            let (b_bytes, b_sha) = workspace.read_bytes(b_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            let (a_bytes, a_sha) = workspace.read_bytes(a_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            let b_img = render_pdf_page_scaled(&b_bytes, bp, 960)?;
            let a_img = render_pdf_page_scaled(&a_bytes, ap, 960)?;
            let diff = visual_diff(&b_img, &a_img)?;
            let preview_bytes = if diff.comparable {
                &diff.png
            } else {
                &a_img.png
            };
            let included = preview_bytes.len() <= MAX_PROOF_IMAGE_BYTES;
            if included {
                images.push(preview_bytes.clone());
            }
            json!({
                "before": { "sha256": b_sha, "page": bp, "width": b_img.width, "height": b_img.height },
                "after": { "sha256": a_sha, "page": ap, "width": a_img.width, "height": a_img.height },
                "comparable": diff.comparable,
                "changedPixels": if diff.comparable { Some(diff.changed_pixels) } else { None },
                "changedBounds": diff.changed_bounds,
                "changedFraction": if diff.comparable { Some(diff.changed_pixels as f64 / f64::from(a_img.width * a_img.height)) } else { None },
                "previewIncluded": included,
            })
        }
        "recto_review_pdf_editions" => {
            let b_path = args
                .get("before")
                .and_then(Value::as_str)
                .ok_or("Missing before.")?;
            let a_path = args
                .get("after")
                .and_then(Value::as_str)
                .ok_or("Missing after.")?;
            let off = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let lim = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 50) as usize;
            let (b_bytes, b_sha) = workspace.read_bytes(b_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            let (a_bytes, a_sha) = workspace.read_bytes(a_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            let b_scan = scan_pdf_pages(&b_bytes, None)?;
            let a_scan = scan_pdf_pages(&a_bytes, None)?;
            let matched = match_proof_pages(&b_scan, &a_scan);
            let slice: Vec<_> = matched.iter().skip(off).take(lim).cloned().collect();
            json!({
                "beforeSha256": b_sha, "afterSha256": a_sha,
                "beforePageCount": b_scan.len(), "afterPageCount": a_scan.len(),
                "total": matched.len(), "pages": slice,
                "nextOffset": (off + slice.len() < matched.len()).then_some(off + slice.len()),
            })
        }
        "recto_review_publication_change" => {
            let pid = args
                .get("planId")
                .and_then(Value::as_str)
                .ok_or("Missing planId.")?;
            let (after, _) = plans.preview(workspace, pid)?;
            let before = workspace.load_project(&after.file, Some(&after.revision))?;
            let b_pages: Vec<(String, u32)> = before
                .source
                .spreads
                .iter()
                .flat_map(|s| s.pages.iter().map(|p| (p.id.clone(), p.page_number)))
                .collect();
            let a_pages: Vec<(String, u32)> = after
                .source
                .spreads
                .iter()
                .flat_map(|s| s.pages.iter().map(|p| (p.id.clone(), p.page_number)))
                .collect();
            json!({
                "planId": pid, "revision": before.revision,
                "beforePageCount": b_pages.len(), "afterPageCount": a_pages.len(),
            })
        }
        "recto_locate_pdf_text" => {
            let pdf_path = args
                .get("pdf")
                .and_then(Value::as_str)
                .ok_or("Missing pdf.")?;
            let quote = args
                .get("quote")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or("Missing quote.")?;
            let mc = args
                .get("matchCase")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let sp = args.get("startPage").and_then(Value::as_u64).unwrap_or(1) as usize;
            let pl = args.get("pageLimit").and_then(Value::as_u64).unwrap_or(12) as usize;
            let (bytes, sha) = workspace.read_bytes(pdf_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            let (mut res, preview) = locate_pdf_text(&bytes, quote, mc, sp, pl)?;
            if let Some(png) = preview {
                if png.len() <= MAX_PROOF_IMAGE_BYTES {
                    images.push(png);
                }
            }
            res["sha256"] = json!(sha);
            res
        }
        "recto_render_pdf_region" => {
            let pdf_path = args
                .get("pdf")
                .and_then(Value::as_str)
                .ok_or("Missing pdf.")?;
            let page = args
                .get("page")
                .and_then(Value::as_u64)
                .ok_or("Missing page.")? as usize;
            let bounds = parse_bounds(args.get("bounds").ok_or("Missing bounds.")?)?;
            let rev = args.get("revision").and_then(Value::as_str);
            let max_edge = args.get("maxEdge").and_then(Value::as_u64).unwrap_or(1200) as u32;
            let (bytes, sha) = workspace.read_bytes(pdf_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            if rev.is_some_and(|e| e != sha) {
                return Err("The PDF changed. Locate the region in the current edition.".into());
            }
            let proof = render_pdf_region(&bytes, page, bounds, max_edge)?;
            let included = proof.png.len() <= MAX_PROOF_IMAGE_BYTES;
            if included {
                images.push(proof.png);
            }
            json!({
                "sha256": sha, "page": page, "width": proof.width, "height": proof.height,
                "dpi": proof.dpi, "previewIncluded": included,
            })
        }
        "recto_verify_pdf_proof_regions" | "recto_run_proof_contract" => {
            let (approved_pdf_path, approved_rev, checks, max_edge) = if name
                == "recto_run_proof_contract"
            {
                let c_path = args
                    .get("contract")
                    .and_then(Value::as_str)
                    .ok_or("Missing contract.")?;
                let (c_bytes, c_sha) =
                    workspace.read_bytes(c_path, Some(&[".rectoproof"]), 64 * 1024)?;
                if args
                    .get("contractRevision")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r != c_sha)
                {
                    return Err("The proof contract changed. Read it again.".into());
                }
                let c_val: Value = serde_json::from_slice(&c_bytes).map_err(|e| e.to_string())?;
                let ap = c_val["approvedPdf"]
                    .as_str()
                    .ok_or("Invalid contract approvedPdf.")?
                    .to_string();
                let ar = c_val["approvedRevision"].as_str().map(str::to_string);
                let ch = c_val["checks"]
                    .as_array()
                    .cloned()
                    .ok_or("Missing checks.")?;
                let me = c_val["maxEdge"].as_u64().unwrap_or(960) as u32;
                (ap, ar, ch, me)
            } else {
                let ap = args
                    .get("approvedPdf")
                    .and_then(Value::as_str)
                    .ok_or("Missing approvedPdf.")?
                    .to_string();
                let ar = args
                    .get("approvedRevision")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let ch = args
                    .get("checks")
                    .and_then(Value::as_array)
                    .cloned()
                    .ok_or("Missing checks.")?;
                let me = args.get("maxEdge").and_then(Value::as_u64).unwrap_or(960) as u32;
                (ap, ar, ch, me)
            };
            let cur_path = args
                .get("currentPdf")
                .and_then(Value::as_str)
                .ok_or("Missing currentPdf.")?;
            let cur_rev = args.get("currentRevision").and_then(Value::as_str);
            let (app_bytes, app_sha) =
                workspace.read_bytes(&approved_pdf_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            if approved_rev.as_deref().is_some_and(|r| r != app_sha) {
                return Err("The approved PDF changed. Confirm its revision again.".into());
            }
            let (cur_bytes, cur_sha) =
                workspace.read_bytes(cur_path, Some(&[".pdf"]), MAX_PDF_BYTES)?;
            if cur_rev.is_some_and(|r| r != cur_sha) {
                return Err("The current PDF changed. Confirm its revision again.".into());
            }

            let mut rows = Vec::new();
            let mut all_passed = true;
            for ck in checks {
                let cname = ck["name"].as_str().unwrap_or("check");
                let ap_pg = ck["approved"]["page"].as_u64().unwrap_or(1) as usize;
                let cu_pg = ck["current"]["page"].as_u64().unwrap_or(1) as usize;
                let ap_bounds = parse_bounds(&ck["approved"]["bounds"])?;
                let cu_bounds = parse_bounds(&ck["current"]["bounds"])?;
                let max_frac = ck["maxChangedFraction"].as_f64().unwrap_or(0.0);
                let before = render_pdf_region(&app_bytes, ap_pg, ap_bounds, max_edge)?;
                let after = render_pdf_region(&cur_bytes, cu_pg, cu_bounds, max_edge)?;
                let same_sz = (before.width_pt - after.width_pt).abs() <= 0.01
                    && (before.height_pt - after.height_pt).abs() <= 0.01;
                let diff = if same_sz {
                    Some(visual_diff(&before, &after)?)
                } else {
                    None
                };
                let frac = diff
                    .as_ref()
                    .filter(|d| d.comparable)
                    .map(|d| d.changed_pixels as f64 / f64::from(after.width * after.height));
                let status = match frac {
                    None => "geometry-changed",
                    Some(f) if f > max_frac => "changed",
                    Some(_) => "passed",
                };
                if status != "passed" {
                    all_passed = false;
                    if images.is_empty() {
                        let preview = diff
                            .as_ref()
                            .filter(|d| d.comparable)
                            .map(|d| &d.png)
                            .unwrap_or(&after.png);
                        if preview.len() <= MAX_PROOF_IMAGE_BYTES {
                            images.push(preview.clone());
                        }
                    }
                }
                rows.push(json!({ "name": cname, "status": status, "changedFraction": frac }));
            }
            json!({ "passed": all_passed, "approvedRevision": app_sha, "currentRevision": cur_sha, "rows": rows })
        }
        "recto_render_preview_image" => {
            let (loaded, _) = load_review_source(workspace, plans, args)?;
            let target = if let Some(pg) = args.get("page").and_then(Value::as_u64) {
                Err(pg as usize)
            } else {
                let sp = args
                    .get("spread")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(loaded.source.active_spread_index + 1);
                Ok(sp)
            };
            let max_edge = args.get("maxEdge").and_then(Value::as_u64).unwrap_or(1200) as u32;
            let (proof, spread_num, pages, warnings) =
                render_publication_proof(&loaded.source, target, max_edge)?;
            images.push(proof.png);
            json!({
                "revision": loaded.revision,
                "planId": args.get("planId"),
                "spread": spread_num,
                "pages": pages,
                "width": proof.width,
                "height": proof.height,
                "warnings": warnings,
            })
        }
        "recto_view_shared_canvas" => {
            let canvas = args
                .get("canvas")
                .and_then(Value::as_str)
                .ok_or("Missing canvas.")?;
            let leaf = canvas.rsplit('/').next().unwrap_or("");
            let valid = leaf
                .strip_prefix("recto-canvas-")
                .and_then(|s| s.strip_suffix(".png"))
                .is_some_and(|m| m.len() == 20 && m.bytes().all(|b| b.is_ascii_alphanumeric()));
            if !valid {
                return Err("Use the canvas filename from the desktop review dialog.".into());
            }
            let (png, _) = workspace.read_bytes(canvas, Some(&[".png"]), MAX_PROOF_IMAGE_BYTES)?;
            images.push(png);
            json!({ "canvas": canvas, "view": "editor-canvas-snapshot" })
        }
        "recto_read_spread" => {
            let (loaded, _) = load_review_source(workspace, plans, args)?;
            let st = &loaded.source;
            let sp_arg = args
                .get("spread")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let pg_arg = args.get("page").and_then(Value::as_u64).map(|v| v as u32);
            let (sp_idx, sp) = if let Some(snum) = sp_arg {
                let i = snum.saturating_sub(1);
                (
                    i,
                    st.spreads
                        .get(i)
                        .ok_or("The requested spread is missing.")?,
                )
            } else if let Some(pnum) = pg_arg {
                st.spreads
                    .iter()
                    .enumerate()
                    .find(|(_, s)| s.pages.iter().any(|p| p.page_number == pnum))
                    .ok_or("The requested page is missing.")?
            } else {
                return Err("Choose a physical page or spread number.".into());
            };
            let page_filter = pg_arg.and_then(|n| {
                sp.pages
                    .iter()
                    .find(|p| p.page_number == n)
                    .map(|p| p.id.as_str())
            });
            let off = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let lim = args.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            let frames: Vec<Value> = sp
                .elements
                .iter()
                .filter(|el| page_filter.is_none_or(|pid| el.page_id() == pid))
                .skip(off)
                .take(lim)
                .map(|el| {
                    let mut obj = json!({
                        "id": el.id(),
                        "pageId": el.page_id(),
                        "positionMm": { "x": el.x(), "y": el.y(), "width": el.width(), "height": el.height() }
                    });
                    if let CanvasElement::Text(t) = el {
                        obj["type"] = json!("text");
                        obj["text"] = json!(t.text.chars().take(300).collect::<String>());
                        obj["font"] = json!(t.font_family);
                        obj["fontSizePt"] = json!(t.font_size_pt);
                    } else if let CanvasElement::Image(i) = el {
                        obj["type"] = json!("image");
                        obj["name"] = json!(i.name);
                        obj["altText"] = json!(i.alt_text);
                    }
                    obj
                })
                .collect();
            json!({
                "revision": loaded.revision,
                "spread": sp_idx + 1,
                "frames": frames,
            })
        }
        "recto_read_story" => {
            let (loaded, _) = load_review_source(workspace, plans, args)?;
            let fid = args
                .get("frameId")
                .and_then(Value::as_str)
                .ok_or("Missing frameId.")?;
            let start = args.get("start").and_then(Value::as_u64).unwrap_or(0) as usize;
            let len = args.get("length").and_then(Value::as_u64).unwrap_or(3000) as usize;
            let (head, frames) = resolve_story(&loaded.source, fid)?;
            let content = recto_core::references::content_of(&head);
            let txt = story_text(&content);
            let units: Vec<u16> = txt.encode_utf16().collect();
            if start > units.len() {
                return Err("The requested offset is beyond the story.".into());
            }
            let end = (start + len).min(units.len());
            let slice = String::from_utf16(&units[start..end])
                .map_err(|_| "Requested range splits a UTF-16 surrogate pair.".to_string())?;
            json!({
                "revision": loaded.revision,
                "storyId": head.id,
                "frameIds": frames.iter().map(|f| &f.id).collect::<Vec<_>>(),
                "start": start,
                "end": end,
                "totalLength": units.len(),
                "nextStart": (end < units.len()).then_some(end),
                "text": slice,
            })
        }
        "recto_run_preflight" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let preset = args
                .get("preset")
                .and_then(Value::as_str)
                .unwrap_or("press");
            let off = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let lim = args.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            let loaded = workspace.load_project(proj, rev)?;
            let issues = run_editor_preflight(&loaded.source);
            let (_, desc) = preset_export_options(preset)?;
            let slice: Vec<_> = issues.iter().skip(off).take(lim).cloned().collect();
            json!({
                "revision": loaded.revision,
                "preset": preset,
                "description": desc,
                "total": issues.len(),
                "errors": issues.iter().filter(|i| i.severity == "error").count(),
                "issues": slice,
                "nextOffset": (off + slice.len() < issues.len()).then_some(off + slice.len()),
            })
        }
        "recto_preview_story_edit" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let base = if let Some(bpid) = args.get("basePlanId").and_then(Value::as_str) {
                plans.preview(workspace, bpid)?.0
            } else {
                workspace.load_project(proj, rev)?
            };
            let fid = args
                .get("frameId")
                .and_then(Value::as_str)
                .ok_or("Missing frameId.")?;
            let ch = args.get("change").ok_or("Missing change.")?;
            let draft = propose_story_change(&base.source, fid, ch)?;
            let mut res = plans.stage(&base, &draft, Vec::new())?;
            res["pageCount"] = json!(draft.spreads.iter().map(|s| s.pages.len()).sum::<usize>());
            res
        }
        "recto_preview_translation" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let xlf = args
                .get("exchange")
                .and_then(Value::as_str)
                .ok_or("Missing exchange.")?;
            let loaded = workspace.load_project(proj, rev)?;
            let (xml_bytes, x_rev) =
                workspace.read_bytes(xlf, Some(&[".xlf", ".xliff"]), MAX_EXCHANGE_BYTES)?;
            let xml_str = std::str::from_utf8(&xml_bytes).map_err(|_| "XLIFF must be UTF-8.")?;
            let filter_ids: Option<HashSet<String>> =
                args.get("unitIds").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                });
            let mut applied_state = loaded.source.clone();
            let result = apply_xliff_exchange(&mut applied_state, xml_str, filter_ids.as_ref())?;
            if result.applied_count == 0 {
                json!({
                    "planId": null,
                    "sourceRevision": loaded.revision,
                    "appliedCount": 0,
                    "blockedCount": result.blocked_count,
                })
            } else {
                let mut staged = plans.stage(&loaded, &applied_state, vec![(xlf.into(), x_rev)])?;
                staged["appliedCount"] = json!(result.applied_count);
                staged["blockedCount"] = json!(result.blocked_count);
                staged
            }
        }
        "recto_preview_layout_edit" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let base = if let Some(bpid) = args.get("basePlanId").and_then(Value::as_str) {
                plans.preview(workspace, bpid)?.0
            } else {
                workspace.load_project(proj, rev)?
            };
            let changes = args
                .get("changes")
                .and_then(Value::as_array)
                .ok_or("Missing changes.")?;
            let (draft, created_ids) = propose_document_changes(workspace, &base.source, changes)?;
            let mut res = plans.stage(&base, &draft, Vec::new())?;
            res["createdFrameIds"] = json!(created_ids);
            res["pageCount"] = json!(draft.spreads.iter().map(|s| s.pages.len()).sum::<usize>());
            res
        }
        "recto_appearance" => {
            let profile = if let Some(p) = args.get("profile").and_then(Value::as_str) {
                let (bytes, _) = workspace.read_bytes(p, Some(&[".rectoappearance"]), 8192)?;
                let txt =
                    std::str::from_utf8(&bytes).map_err(|_| "Appearance file must be UTF-8.")?;
                parse_appearance(txt)?
            } else {
                Appearance::default()
            };
            json!({ "appearance": profile })
        }
        "recto_inspect_book" => {
            let book = args
                .get("book")
                .and_then(Value::as_str)
                .ok_or("Missing book.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let (_, sha, report) = run_book_archive_assemble(workspace, book, rev)?;
            json!({ "revision": sha, "report": report })
        }
        "recto_check_idml_handoff" => {
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let off = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let lim = args.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            let loaded = workspace.load_project(proj, rev)?;
            let summary = recto_export::idml_export::idml_handoff(&loaded.source)?;
            let all = idml_handoff_findings(&loaded.source);
            let slice: Vec<_> = all.iter().skip(off).take(lim).cloned().collect();
            json!({
                "revision": loaded.revision, "summary": summary, "total": all.len(), "findings": slice,
                "nextOffset": (off + slice.len() < all.len()).then_some(off + slice.len()),
            })
        }
        "recto_compare_book_proof" => {
            let book = args
                .get("book")
                .and_then(Value::as_str)
                .ok_or("Missing book.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let (assembled, sha, report) = run_book_archive_assemble(workspace, book, rev)?;
            let fonts = FontManager::new();
            fonts.restore_fonts(assembled.embedded_fonts.as_deref().unwrap_or(&[]));
            let pdf =
                export_document_to_pdf_bytes(&assembled, &PdfExportOptions::default(), &fonts)?;
            json!({ "revision": sha, "report": report, "pdfPages": pdf.page_count })
        }
        "recto_render_book_proof_page" => {
            let book = args
                .get("book")
                .and_then(Value::as_str)
                .ok_or("Missing book.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let page = args.get("page").and_then(Value::as_u64).unwrap_or(1) as usize;
            let max_edge = args.get("maxEdge").and_then(Value::as_u64).unwrap_or(1200) as u32;
            let (assembled, sha, _) = run_book_archive_assemble(workspace, book, rev)?;
            let (proof, _, _, _) = render_publication_proof(&assembled, Err(page), max_edge)?;
            images.push(proof.png);
            json!({ "revision": sha, "page": page, "width": proof.width, "height": proof.height })
        }
        "recto_compile_publication" => {
            workspace.assert_writable()?;
            let recipe: CompileRecipe =
                serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
            if recipe.output.is_none() {
                return Ok((plan_publication(workspace, &recipe)?, images));
            }
            let (report, outputs, preview_png) = compile_publication(workspace, &recipe)?;
            if preview_png.len() <= MAX_PROOF_IMAGE_BYTES {
                images.push(preview_png);
            }
            return Ok((json!({ "report": report, "outputs": outputs }), images));
        }
        "recto_save_proof_contract" => {
            workspace.assert_writable()?;
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let payload = serde_json::to_vec_pretty(args).map_err(|e| e.to_string())?;
            workspace.write_new_file(out, Some(".rectoproof"), &payload)?
        }
        "recto_export_imposition_proof" => {
            workspace.assert_writable()?;
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let loaded = workspace.load_project(proj, rev)?;
            let fonts = FontManager::new();
            fonts.restore_fonts(loaded.source.embedded_fonts.as_deref().unwrap_or(&[]));
            let opts = PdfExportOptions {
                booklet: Some(
                    args.get("bindingMode")
                        .and_then(Value::as_str)
                        .unwrap_or("saddle-stitch")
                        .into(),
                ),
                include_crop_marks: args
                    .get("includeCutMarks")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                ..Default::default()
            };
            let pdf = export_document_to_pdf_bytes(&loaded.source, &opts, &fonts)?;
            let mut w = workspace.write_new_file(out, Some(".pdf"), &pdf.bytes)?;
            w["sourceRevision"] = json!(loaded.revision);
            w["pageCount"] = json!(pdf.page_count);
            w
        }
        "recto_export_book_package" => {
            workspace.assert_writable()?;
            let book = args
                .get("book")
                .and_then(Value::as_str)
                .ok_or("Missing book.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let (assembled, sha, report) = run_book_archive_assemble(workspace, book, rev)?;
            let fonts = FontManager::new();
            fonts.restore_fonts(assembled.embedded_fonts.as_deref().unwrap_or(&[]));
            let zip_bytes = export_print_package_zip(&assembled, &fonts)?;
            let mut w = workspace.write_new_file(out, Some(".zip"), &zip_bytes)?;
            w["sourceRevision"] = json!(sha);
            w["report"] = report;
            w
        }
        "recto_offer_desktop_proposal" => {
            workspace.assert_writable()?;
            let pid = args
                .get("planId")
                .and_then(Value::as_str)
                .ok_or("Missing planId.")?;
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            plans.offer(workspace, pid, out)?
        }
        "recto_compile_book" => {
            workspace.assert_writable()?;
            let book = args
                .get("book")
                .and_then(Value::as_str)
                .ok_or("Missing book.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let preset = args
                .get("preset")
                .and_then(Value::as_str)
                .unwrap_or("press");
            let (assembled, sha, _) = run_book_archive_assemble(workspace, book, rev)?;
            let (mut opts, _) = preset_export_options(preset)?;
            opts.strict = true;
            let fonts = FontManager::new();
            fonts.restore_fonts(assembled.embedded_fonts.as_deref().unwrap_or(&[]));
            let pdf = export_document_to_pdf_bytes(&assembled, &opts, &fonts)?;
            let mut w = workspace.write_new_file(out, Some(".pdf"), &pdf.bytes)?;
            w["sourceRevision"] = json!(sha);
            w["pages"] = json!(pdf.page_count);
            w
        }
        "recto_save_appearance" => {
            workspace.assert_writable()?;
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let mut base = if let Some(bp) = args.get("baseProfile").and_then(Value::as_str) {
                let (bytes, _) = workspace.read_bytes(bp, Some(&[".rectoappearance"]), 8192)?;
                let txt = std::str::from_utf8(&bytes).map_err(|_| "Invalid UTF-8.")?;
                parse_appearance(txt)?
            } else {
                Appearance::default()
            };
            if let Some(patch) = args.get("appearance") {
                let mut val = serde_json::to_value(&base).map_err(|e| e.to_string())?;
                if let (Some(dst), Some(src)) = (val.as_object_mut(), patch.as_object()) {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
                    }
                }
                base = serde_json::from_value(val).map_err(|e| e.to_string())?;
            }
            let raw = serde_json::to_vec_pretty(&base).map_err(|e| e.to_string())?;
            workspace.write_new_file(out, Some(".rectoappearance"), &raw)?
        }
        "recto_save_draft" => {
            let pid = args
                .get("planId")
                .and_then(Value::as_str)
                .ok_or("Missing planId.")?;
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            plans.save(workspace, pid, out)?
        }
        "recto_create_publication" => {
            workspace.assert_writable()?;
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("Missing title.")?;
            let preset = args
                .get("pagePreset")
                .and_then(Value::as_str)
                .unwrap_or("A4");
            let facing = args
                .get("facingPages")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let (w_mm, h_mm) = match preset {
                "US-Letter" => (215.9, 279.4),
                "Book-Trade-6x9" => (152.4, 228.6),
                "Digest-5.5x8.5" => (139.7, 215.9),
                "Zine-A5" => (148.0, 210.0),
                _ => (210.0, 297.0),
            };
            let mut st = initial_editorial_state();
            st.settings.title = title.into();
            st.settings.preset = preset.into();
            st.settings.width_mm = w_mm;
            st.settings.height_mm = h_mm;
            st.settings.facing_pages = facing;
            st.spreads.truncate(1);
            st.spreads[0].pages.truncate(1);
            st.spreads[0].elements.clear();
            let raw = serde_json::to_vec_pretty(&st).map_err(|e| e.to_string())?;
            let mut res = workspace.write_new_file(out, Some(".recto"), &raw)?;
            res["title"] = json!(title);
            res["pageId"] = json!(st.spreads[0].pages[0].id);
            res
        }
        "recto_import_publication" => {
            workspace.assert_writable()?;
            let inp = args
                .get("input")
                .and_then(Value::as_str)
                .ok_or("Missing input.")?;
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let (bytes, _) =
                workspace.read_bytes(inp, Some(&[".idml", ".sla", ".gz"]), 32 * 1024 * 1024)?;
            let fname = inp.rsplit('/').next().unwrap_or(inp);
            let (state, warnings) = if inp.to_ascii_lowercase().ends_with(".idml") {
                let st = parse_idml_package(&bytes)?;
                (
                    st,
                    vec!["Review imported text, links and layout in Recto.".to_string()],
                )
            } else {
                let res = parse_scribus_document(&bytes, fname)?;
                (res.project, res.warnings)
            };
            let serialized = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
            let validated = validate_project_bytes(&serialized)?;
            let out_bytes = serde_json::to_vec_pretty(&validated).map_err(|e| e.to_string())?;
            let mut w = workspace.write_new_file(out, Some(".recto"), &out_bytes)?;
            w["title"] = json!(validated.settings.title);
            w["warnings"] = json!(warnings);
            w
        }
        "recto_compile_pdf" => {
            workspace.assert_writable()?;
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let preset = args
                .get("preset")
                .and_then(Value::as_str)
                .unwrap_or("press");
            let loaded = workspace.load_project(proj, rev)?;
            let (mut opts, desc) = preset_export_options(preset)?;
            opts.strict = true;
            let fonts = FontManager::new();
            fonts.restore_fonts(loaded.source.embedded_fonts.as_deref().unwrap_or(&[]));
            let pdf = export_document_to_pdf_bytes(&loaded.source, &opts, &fonts)?;
            if pdf.bytes.len() > MAX_PDF_BYTES {
                return Err("The PDF exceeds 64 MiB.".into());
            }
            if let Some(r) = rev {
                workspace.confirm_revision(proj, r)?;
            }
            let mut w = workspace.write_new_file(out, Some(".pdf"), &pdf.bytes)?;
            w["pages"] = json!(pdf.page_count);
            w["preset"] = json!(preset);
            w["description"] = json!(desc);
            w["sourceRevision"] = json!(loaded.revision);
            w
        }
        "recto_render_batch" => {
            workspace.assert_writable()?;
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let ds_path = args
                .get("dataset")
                .and_then(Value::as_str)
                .ok_or("Missing dataset.")?;
            let out_dir = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let preset = args
                .get("preset")
                .and_then(Value::as_str)
                .unwrap_or("press");
            let loaded = workspace.load_project(proj, rev)?;
            let (ds_bytes, ds_sha) =
                workspace.read_bytes(ds_path, Some(&[".csv", ".json"]), MAX_DATASET_BYTES)?;
            let ds_txt = std::str::from_utf8(&ds_bytes).map_err(|_| "Dataset must be UTF-8.")?;
            let parsed = parse_dataset(ds_txt)?;
            if parsed.records.is_empty() || parsed.records.len() > MAX_RECORDS {
                return Err("Render between 1 and 100 records per batch.".into());
            }
            let (mut opts, _) = preset_export_options(preset)?;
            opts.strict = true;
            let fonts = FontManager::new();
            fonts.restore_fonts(loaded.source.embedded_fonts.as_deref().unwrap_or(&[]));
            let mut files = Vec::new();
            for (idx, rec) in parsed.records.iter().enumerate() {
                let mut merged = loaded.source.clone();
                merged.settings.title = substitute_tokens(&merged.settings.title, rec);
                for sp in &mut merged.spreads {
                    sp.elements = sp
                        .elements
                        .iter()
                        .map(|e| substitute_element_tokens(e, rec))
                        .collect();
                }
                let pdf = export_document_to_pdf_bytes(&merged, &opts, &fonts)?;
                files.push((format!("record-{:04}.pdf", idx + 1), pdf.bytes));
            }
            let manifest = serde_json::to_vec_pretty(&json!({
                "datasetSha256": ds_sha,
                "sourceRevision": loaded.revision,
                "count": files.len(),
            }))
            .map_err(|e| e.to_string())?;
            files.push(("manifest.json".to_string(), manifest));
            let borrowed: Vec<(&str, Vec<u8>)> =
                files.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
            workspace.write_batch(out_dir, &borrowed)?
        }
        "recto_export_publication" => {
            workspace.assert_writable()?;
            let proj = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or("Missing project.")?;
            let rev = args.get("revision").and_then(Value::as_str);
            let out = args
                .get("output")
                .and_then(Value::as_str)
                .ok_or("Missing output.")?;
            let fmt = args
                .get("format")
                .and_then(Value::as_str)
                .ok_or("Missing format.")?;
            let loaded = workspace.load_project(proj, rev)?;
            let fonts = FontManager::new();
            fonts.restore_fonts(loaded.source.embedded_fonts.as_deref().unwrap_or(&[]));
            let (ext, bytes) = match fmt {
                "epub" => (
                    ".epub",
                    generate_epub_bytes(&loaded.source, &EpubExportOptions::default(), &fonts)?,
                ),
                "fixed-epub" => (
                    ".epub",
                    generate_epub_bytes(
                        &loaded.source,
                        &EpubExportOptions {
                            fixed_layout: true,
                            strict: false,
                        },
                        &fonts,
                    )?,
                ),
                "idml" => (".idml", export_document_to_idml_bytes(&loaded.source)?),
                "xliff" => {
                    let tgt = args
                        .get("targetLanguage")
                        .and_then(Value::as_str)
                        .ok_or("Choose a targetLanguage for XLIFF export.")?;
                    let groups = translation_catalog(&loaded.source)?;
                    let src_lang = loaded.source.settings.language.as_deref().unwrap_or("en");
                    let xml = write_translation_exchange(&groups, src_lang, tgt, &HashMap::new())?;
                    (".xlf", xml.into_bytes())
                }
                _ => return Err(format!("Unknown export format “{fmt}”.")),
            };
            workspace.write_new_file(out, Some(ext), &bytes)?
        }
        _ => return Err(format!("Unknown MCP tool “{name}”.")),
    };
    Ok((report, images))
}

fn reply(output: &mut impl Write, id: Option<&Value>, payload: Value) -> io::Result<()> {
    let Some(id) = id else { return Ok(()) };
    write_response(output, id, payload)
}

fn write_response(output: &mut impl Write, id: &Value, result: impl Serialize) -> io::Result<()> {
    #[derive(Serialize)]
    struct Response<'a, T> {
        jsonrpc: &'static str,
        id: &'a Value,
        result: T,
    }
    serde_json::to_writer(
        &mut *output,
        &Response {
            jsonrpc: "2.0",
            id,
            result,
        },
    )
    .map_err(io::Error::other)?;
    output.write_all(b"\n")?;
    output.flush()
}

struct ToolContent {
    text: String,
    images: Vec<Vec<u8>>,
}

impl Serialize for ToolContent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;

        #[derive(Serialize)]
        #[serde(tag = "type", rename_all = "lowercase")]
        enum Content<'a> {
            Text {
                text: &'a str,
            },
            Image {
                #[serde(rename = "mimeType")]
                mime_type: &'static str,
                data: String,
            },
        }

        let mut sequence = serializer.serialize_seq(Some(1 + self.images.len()))?;
        sequence.serialize_element(&Content::Text { text: &self.text })?;
        for png in &self.images {
            sequence.serialize_element(&Content::Image {
                mime_type: "image/png",
                data: encode_base64(png),
            })?;
        }
        sequence.end()
    }
}

fn reply_error(
    output: &mut impl Write,
    id: Option<&Value>,
    code: i64,
    message: &str,
) -> io::Result<()> {
    let Some(id) = id else { return Ok(()) };
    serde_json::to_writer(
        &mut *output,
        &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    )
    .map_err(io::Error::other)?;
    output.write_all(b"\n")?;
    output.flush()
}

pub fn handle_message(
    line: &str,
    workspace: &PublishingWorkspace,
    plans: &mut DraftPlans,
    output: &mut impl Write,
) -> io::Result<()> {
    let message: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            return reply_error(
                output,
                Some(&Value::Null),
                -32700,
                "Invalid JSON-RPC request.",
            );
        }
    };
    let requested_id = message.get("id");
    let id = requested_id.filter(|value| value.is_string() || value.is_i64() || value.is_u64());
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || (requested_id.is_some() && id.is_none())
    {
        return reply_error(
            output,
            id.or(Some(&Value::Null)),
            -32600,
            "Invalid JSON-RPC request.",
        );
    }
    let Some(method) = message
        .get("method")
        .and_then(Value::as_str)
        .filter(|method| !method.is_empty())
    else {
        return reply_error(
            output,
            id.or(Some(&Value::Null)),
            -32600,
            "Invalid JSON-RPC request.",
        );
    };
    // Notifications have no response channel and cannot run a publishing tool.
    let Some(request_id) = id else {
        return Ok(());
    };
    match method {
        "initialize" => reply(
            output,
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "recto", "version": env!("CARGO_PKG_VERSION") },
                "instructions": if workspace.writable {
                    "Paths are relative to the configured workspace. Preview and review drafts before applying changes."
                } else {
                    "Paths are relative to the configured workspace. This server is running in read-only mode."
                }
            }),
        ),
        "ping" => reply(output, id, json!({})),
        "tools/list" => reply(
            output,
            id,
            json!({ "tools": descriptors(workspace.writable) }),
        ),
        "tools/call" => {
            let params = message.get("params");
            let Some(name) = params
                .and_then(|v| v.get("name"))
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
            else {
                return reply_error(output, id, -32602, "tools/call requires a tool name.");
            };
            let empty_obj = json!({});
            let args = params
                .and_then(|v| v.get("arguments"))
                .unwrap_or(&empty_obj);
            if !args.is_object() {
                return reply_error(output, id, -32602, "Tool arguments must be a JSON object.");
            }
            match dispatch_tool(name, args, workspace, plans) {
                Ok((val, imgs)) => {
                    #[derive(Serialize)]
                    struct ToolResult {
                        content: ToolContent,
                    }
                    write_response(
                        output,
                        request_id,
                        ToolResult {
                            content: ToolContent {
                                text: serde_json::to_string(&val).map_err(io::Error::other)?,
                                images: imgs,
                            },
                        },
                    )
                }
                Err(msg) => reply(
                    output,
                    id,
                    json!({ "isError": true, "content": [{ "type": "text", "text": msg }] }),
                ),
            }
        }
        _ => reply_error(output, id, -32601, "Unsupported MCP method."),
    }
}

pub fn serve(dir: &Path, writable: bool) -> Result<(), String> {
    let workspace = PublishingWorkspace::open(dir, writable)?;
    let mut plans = DraftPlans::default();
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut input)
            .take((MAX_REQUEST_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| "Could not read standard input.".to_string())?;
        if read == 0 {
            return Ok(());
        }
        let response = if read > MAX_REQUEST_BYTES {
            if line.last() != Some(&b'\n') {
                input
                    .skip_until(b'\n')
                    .map_err(|_| "Could not read standard input.".to_string())?;
            }
            reply_error(
                &mut stdout,
                Some(&Value::Null),
                -32600,
                "MCP request exceeds 16 MiB. Use workspace files for large publishing inputs.",
            )
        } else {
            match std::str::from_utf8(&line) {
                Ok(text) if text.trim().is_empty() => Ok(()),
                Ok(text) => handle_message(text, &workspace, &mut plans, &mut stdout),
                Err(_) => reply_error(
                    &mut stdout,
                    Some(&Value::Null),
                    -32700,
                    "MCP request must use UTF-8.",
                ),
            }
        };
        response.map_err(|_| "Could not write MCP response.".to_string())?;
        if line.capacity() > 1024 * 1024 {
            line = Vec::new();
        }
    }
}
