mod compile;
mod imposition;
mod mcp;
mod plans;
mod project;
mod proof;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::{fs, process::ExitCode};

use recto_core::book::{
    assemble_book, calculate_cover_spine_metrics, read_book_archive, BindingType, BookChapter,
    CoverSpineConfig, PaperStockPreset, RectoBook,
};
use recto_core::data_merge::{
    generate_repeater_spreads, parse_dataset, substitute_element_tokens, substitute_tokens,
};
use recto_core::model::defaults::initial_editorial_state;
use recto_core::model::types::{ParagraphStyle, ProjectState};
use recto_core::model::validation::parse_project;
use recto_core::preflight::run_editor_preflight;
use recto_core::references::publication_headings;
use recto_export::epub::{generate_epub_bytes, EpubExportOptions};
use recto_export::flipbook::generate_flipbook_html;
use recto_export::idml_export::export_document_to_idml_bytes;
use recto_export::package::export_print_package_zip;
use recto_export::pdf_export::{export_document_to_pdf_bytes, PdfExportOptions};
use recto_layout::fonts::FontManager;

use crate::compile::{compile_publication, preset_export_options, CompileRecipe};
use crate::project::{sha256_hex, PublishingWorkspace, MAX_DATASET_BYTES, MAX_PROJECT_BYTES};
use crate::proof::inspect_delivery_pdf;

const DATA_LIMIT: usize = 4 * 1024 * 1024;
const PROJECT_LIMIT: usize = 50 * 1024 * 1024;
const MAX_CHAPTERS: usize = 500;

fn print_help() {
    println!(
        "\nRecto Studio Pure-Rust Publishing Engine (CLI)
================================================
Usage:
  recto build <file.recto|file.json> [options]
  recto render <template.recto> --data <file|-> --output <new-directory>
  recto compile <recipe.json> [--workspace <folder>]
  recto book <sync|toc|build|spine> <manifest.rectobook> [options]
  recto preflight <file.recto|file.json> [--json]
  recto inspect <file.recto|file.pdf|file.idml>
  recto mcp --workspace <folder> [--allow-write]
  recto --version
  recto --help

Build Options:
  --data <file>         Data-merge repeater spreads from CSV or JSON
  --export <format>     pdf, cmyk, pdf/x-1a, pdf/x-4, pdf/ua-1, epub, fixed-epub, flipbook, package, idml
  --preset <name>       screen, accessible, print, press, flattened, pdfx1a, pdfx4
  --output <path>       Destination output path
  --bleed               Include bleed area
  --crop-marks          Include vector crop marks
  --registration        Include 4-color registration marks
  --color-bars          Include DeviceCMYK calibration swatches
  --booklet <mode>      saddle-stitch, 2up, or mini-zine\n"
    );
}

fn load_project_from_disk(path: &Path) -> Result<ProjectState, String> {
    let raw =
        fs::read_to_string(path).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    if raw.len() > PROJECT_LIMIT {
        return Err("Project file exceeds 50 MiB limit.".into());
    }
    parse_project(&raw, &initial_editorial_state()).map_err(|e| e.to_string())
}

fn read_bounded_stdin_or_file(src: &str, limit: usize) -> Result<String, String> {
    if src == "-" {
        let mut buf = Vec::new();
        std::io::stdin()
            .take((limit + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed reading stdin: {e}"))?;
        if buf.len() > limit {
            return Err("Stdin input exceeds size limit.".into());
        }
        return String::from_utf8(buf).map_err(|_| "Stdin data must be valid UTF-8.".to_string());
    }
    let raw = fs::read_to_string(src).map_err(|e| format!("Failed reading {src}: {e}"))?;
    if raw.len() > limit {
        return Err("Input file exceeds size limit.".into());
    }
    Ok(raw)
}

fn expand_equals_flags(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() * 2);
    for arg in args {
        if arg.starts_with("--") {
            if let Some((k, v)) = arg.split_once('=') {
                out.push(k.to_string());
                out.push(v.to_string());
                continue;
            }
        }
        out.push(arg.clone());
    }
    out
}

fn slugify(title: &str) -> String {
    let s: String = title
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "recto-publication".into()
    } else {
        trimmed.into()
    }
}

fn run_build(args: &[String]) -> Result<(), String> {
    let mut input: Option<String> = None;
    let mut data_file: Option<String> = None;
    let mut export_fmt = "pdf".to_string();
    let mut preset_name: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut bleed = false;
    let mut crop_marks = false;
    let mut registration = false;
    let mut color_bars = false;
    let mut booklet: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data" => {
                i += 1;
                data_file = Some(args.get(i).ok_or("--data requires a value")?.clone());
            }
            "--export" => {
                i += 1;
                export_fmt = args
                    .get(i)
                    .ok_or("--export requires a value")?
                    .to_ascii_lowercase();
            }
            "--preset" => {
                i += 1;
                preset_name = Some(args.get(i).ok_or("--preset requires a value")?.clone());
            }
            "--output" | "-o" => {
                i += 1;
                output_path = Some(args.get(i).ok_or("--output requires a value")?.clone());
            }
            "--booklet" => {
                i += 1;
                booklet = Some(args.get(i).ok_or("--booklet requires a value")?.clone());
            }
            "--bleed" => bleed = true,
            "--crop-marks" => crop_marks = true,
            "--registration" => registration = true,
            "--color-bars" => color_bars = true,
            other if !other.starts_with('-') && input.is_none() => input = Some(other.to_string()),
            unknown => return Err(format!("Unknown build option: {unknown}")),
        }
        i += 1;
    }

    let in_file = input.ok_or("Specify an input .recto or .json document.")?;
    let mut state = load_project_from_disk(Path::new(&in_file))?;

    if let Some(ref dpath) = data_file {
        let raw_data = read_bounded_stdin_or_file(dpath, DATA_LIMIT)?;
        let parsed = parse_dataset(&raw_data)?;
        if let Some(first_sp) = state.spreads.first().cloned() {
            state.spreads = generate_repeater_spreads(&first_sp, &parsed.records, 0, 1, None);
        }
    }

    let default_base = slugify(&state.settings.title);
    let default_ext = match export_fmt.as_str() {
        "flipbook" | "html" => "html",
        "epub" | "fixed-epub" => "epub",
        "package" | "zip" => "zip",
        "idml" => "idml",
        _ => "pdf",
    };
    let dest =
        PathBuf::from(output_path.unwrap_or_else(|| format!("{default_base}.{default_ext}")));
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating output folder: {e}"))?;
        }
    }

    let fonts = FontManager::new();
    fonts.restore_fonts(state.embedded_fonts.as_deref().unwrap_or(&[]));

    let out_bytes: Vec<u8> = match export_fmt.as_str() {
        "flipbook" | "html" => generate_flipbook_html(&state).into_bytes(),
        "epub" => generate_epub_bytes(&state, &EpubExportOptions::default(), &fonts)?,
        "fixed-epub" => generate_epub_bytes(
            &state,
            &EpubExportOptions {
                fixed_layout: true,
                strict: false,
            },
            &fonts,
        )?,
        "package" | "zip" => export_print_package_zip(&state, &fonts)?,
        "idml" => export_document_to_idml_bytes(&state)?,
        "pdf" | "cmyk" | "pdf/x-1a" | "pdfx1a" | "pdf/x-4" | "pdfx4" | "pdf/ua-1" | "pdfua1" => {
            let mut opts = if let Some(ref preset) = preset_name {
                preset_export_options(preset)?.0
            } else {
                match export_fmt.as_str() {
                    "pdf/x-1a" | "pdfx1a" => PdfExportOptions {
                        press_standard: Some("pdfx1a-2003".into()),
                        ..Default::default()
                    },
                    "pdf/x-4" | "pdfx4" => PdfExportOptions {
                        press_standard: Some("pdfx4".into()),
                        ..Default::default()
                    },
                    "pdf/ua-1" | "pdfua1" => PdfExportOptions {
                        accessibility: Some("pdfua1".into()),
                        tagged: true,
                        ..Default::default()
                    },
                    _ => PdfExportOptions::default(),
                }
            };
            if bleed {
                opts.include_bleed = true;
            }
            if crop_marks {
                opts.include_crop_marks = true;
            }
            if registration {
                opts.include_registration_marks = true;
            }
            if color_bars {
                opts.include_color_bars = true;
            }
            if booklet.is_some() {
                opts.booklet = booklet;
            }
            let res = export_document_to_pdf_bytes(&state, &opts, &fonts)?;
            for w in &res.warnings {
                eprintln!("[Recto CLI] Warning: {w}");
            }
            res.bytes
        }
        other => return Err(format!("Unsupported export format: {other}")),
    };

    fs::write(&dest, &out_bytes).map_err(|e| format!("Failed writing output: {e}"))?;
    println!(
        "[Recto CLI] Wrote {} ({} bytes)",
        dest.display(),
        out_bytes.len()
    );
    Ok(())
}

fn run_render(args: &[String]) -> Result<(), String> {
    let Some(template_path) = args.first().filter(|a| !a.starts_with('-')) else {
        return Err("Specify a .recto template for recto render.".into());
    };
    let mut data_src: Option<String> = None;
    let mut out_dir: Option<String> = None;
    let mut preset = "print".to_string();
    let mut editions: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--data" => {
                i += 1;
                data_src = Some(args.get(i).ok_or("--data requires a value")?.clone());
            }
            "--output" => {
                i += 1;
                out_dir = Some(args.get(i).ok_or("--output requires a value")?.clone());
            }
            "--preset" => {
                i += 1;
                preset = args.get(i).ok_or("--preset requires a value")?.clone();
            }
            "--edition" => {
                i += 1;
                editions.push(args.get(i).ok_or("--edition requires a value")?.clone());
            }
            other => return Err(format!("Unknown render option {other}")),
        }
        i += 1;
    }
    let ds_arg = data_src.ok_or("Provide --data and a new --output directory.")?;
    let out_arg = out_dir.ok_or("Provide --data and a new --output directory.")?;
    let mut template = load_project_from_disk(Path::new(template_path))?;
    if !editions.is_empty() {
        let conds = template.conditions.as_deref_mut().unwrap_or(&mut []);
        for name in &editions {
            if !conds.iter().any(|c| &c.name == name) {
                return Err(format!("Unknown edition “{name}”."));
            }
        }
        for c in conds {
            c.visible = editions.contains(&c.name);
        }
    }
    let raw_data = read_bounded_stdin_or_file(&ds_arg, MAX_DATASET_BYTES)?;
    let parsed = parse_dataset(&raw_data)?;
    if parsed.records.is_empty() || parsed.records.len() > 10_000 {
        return Err("Render needs between 1 and 10,000 records.".into());
    }
    let dest = PathBuf::from(&out_arg);
    if dest.exists() {
        return Err("The output path already exists. Choose a new batch directory.".into());
    }
    fs::create_dir_all(&dest).map_err(|e| format!("Could not create output directory: {e}"))?;

    let (mut opts, _) = preset_export_options(&preset)?;
    opts.strict = true;
    let fonts = FontManager::new();
    fonts.restore_fonts(template.embedded_fonts.as_deref().unwrap_or(&[]));

    let mut files = Vec::new();
    for (idx, record) in parsed.records.iter().enumerate() {
        let mut proj = template.clone();
        proj.settings.title = substitute_tokens(&proj.settings.title, record);
        for sp in &mut proj.spreads {
            sp.elements = sp
                .elements
                .iter()
                .map(|el| substitute_element_tokens(el, record))
                .collect();
        }
        let pdf = export_document_to_pdf_bytes(&proj, &opts, &fonts)?;
        let fname = format!("record-{:05}.pdf", idx + 1);
        fs::write(dest.join(&fname), &pdf.bytes).map_err(|e| e.to_string())?;
        files.push(fname);
    }
    let manifest = serde_json::json!({
        "version": 1,
        "preset": preset,
        "editions": editions,
        "files": files,
    });
    fs::write(
        dest.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    println!(
        "[Recto CLI] Rendered {} PDFs to {}",
        files.len(),
        dest.display()
    );
    Ok(())
}

fn run_compile(args: &[String]) -> Result<(), String> {
    let mut recipe_rel: Option<String> = None;
    let mut workspace_dir: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--workspace" => {
                i += 1;
                workspace_dir = Some(args.get(i).ok_or("--workspace requires a folder")?.clone());
            }
            other if !other.starts_with('-') && recipe_rel.is_none() => {
                recipe_rel = Some(other.to_string());
            }
            unknown => return Err(format!("Unknown compile option: {unknown}")),
        }
        i += 1;
    }
    let rpath = recipe_rel.ok_or("Usage: recto compile <recipe.json> [--workspace <folder>]")?;
    let ws_root = workspace_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let workspace = PublishingWorkspace::open(&ws_root, true)?;
    let (bytes, _) = workspace.read_bytes(&rpath, Some(&[".json"]), 64 * 1024)?;
    let recipe: CompileRecipe =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid recipe JSON: {e}"))?;
    let (report, outputs, _) = compile_publication(&workspace, &recipe)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({ "report": report, "outputs": outputs }))
            .map_err(|e| e.to_string())?
    );
    Ok(())
}

fn resolve_safe_chapter_path(book_dir: &Path, chapter_rel: &str) -> Result<PathBuf, String> {
    if chapter_rel.is_empty()
        || Path::new(chapter_rel).is_absolute()
        || chapter_rel.split(['/', '\\']).any(|c| c == "..")
    {
        return Err(format!("Unsafe chapter path: {chapter_rel}"));
    }
    let canon_root = fs::canonicalize(book_dir).map_err(|e| e.to_string())?;
    let candidate = fs::canonicalize(book_dir.join(chapter_rel))
        .map_err(|e| format!("Missing chapter file {chapter_rel}: {e}"))?;
    if !candidate.starts_with(&canon_root) {
        return Err(format!("Chapter escapes book folder: {chapter_rel}"));
    }
    Ok(candidate)
}

fn run_book(args: &[String]) -> Result<(), String> {
    let Some(action) = args.first() else {
        return Err("Usage: recto book <sync|toc|build|spine> <manifest.rectobook>".into());
    };
    let mut book_file: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut bleed = false;
    let mut crop_marks = false;
    let mut registration = false;
    let mut color_bars = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--output" | "-o" => {
                i += 1;
                output_path = Some(args.get(i).ok_or("--output requires a value")?.clone());
            }
            "--bleed" => bleed = true,
            "--crop-marks" => crop_marks = true,
            "--registration" => registration = true,
            "--color-bars" => color_bars = true,
            other if !other.starts_with('-') && book_file.is_none() => {
                book_file = Some(other.to_string());
            }
            unknown => return Err(format!("Unknown book option: {unknown}")),
        }
        i += 1;
    }
    let manifest_rel = book_file.ok_or("Specify a .rectobook manifest file.")?;
    let book_path = Path::new(&manifest_rel);
    let book_dir = book_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let raw = fs::read_to_string(book_path).map_err(|e| e.to_string())?;
    let mut chapter_paths: HashMap<String, PathBuf> = HashMap::new();
    let mut chapter_states: HashMap<String, ProjectState> = HashMap::new();
    let is_archive = serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .is_some_and(|v| {
            v.get("version").is_some()
                || v.get("chapters")
                    .and_then(|c| c.as_array())
                    .and_then(|a| a.first())
                    .is_some_and(|ch| ch.get("state").is_some())
        });
    let mut book: RectoBook = if is_archive {
        let defaults = initial_editorial_state();
        let archive = read_book_archive(&raw, &|ch| {
            parse_project(ch, &defaults).map_err(|e| e.to_string())
        })?;
        let mut chapters = Vec::with_capacity(archive.chapters.len());
        for ch in archive.chapters {
            let pages: u32 = ch.state.spreads.iter().map(|s| s.pages.len() as u32).sum();
            chapters.push(BookChapter {
                id: ch.id.clone(),
                file_path: ch.name.clone(),
                title: ch.state.settings.title.clone(),
                force_recto_opening: ch.recto,
                start_page_number: 1,
                page_count: pages,
            });
            chapter_states.insert(ch.id, ch.state);
        }
        RectoBook {
            title: archive.title,
            style_source_chapter_id: chapters.first().map(|c| c.id.clone()).unwrap_or_default(),
            references: archive.references,
            chapters,
        }
    } else {
        serde_json::from_str(&raw).map_err(|e| format!("Invalid .rectobook JSON: {e}"))?
    };
    if book.chapters.is_empty() || book.chapters.len() > MAX_CHAPTERS {
        return Err("A book needs between 1 and 500 chapters.".into());
    }
    if chapter_states.is_empty() {
        for ch in &book.chapters {
            let p = resolve_safe_chapter_path(book_dir, &ch.file_path)?;
            let st = load_project_from_disk(&p)?;
            chapter_paths.insert(ch.id.clone(), p);
            chapter_states.insert(ch.id.clone(), st);
        }
    }

    match action.as_str() {
        "sync" => {
            if chapter_paths.is_empty() {
                return Err(
                    "Cannot sync styles back to disk for a self-contained portable book archive."
                        .into(),
                );
            }
            let src = chapter_states
                .get(&book.style_source_chapter_id)
                .or_else(|| chapter_states.get(&book.chapters[0].id))
                .ok_or("Missing style source chapter.")?
                .clone();
            let style_count = src.paragraph_styles.len();
            let mut synced = 0usize;
            for ch in &book.chapters {
                if ch.id == book.style_source_chapter_id {
                    continue;
                }
                if let Some(st) = chapter_states.get_mut(&ch.id) {
                    let existing: HashMap<&str, usize> = st
                        .paragraph_styles
                        .iter()
                        .enumerate()
                        .map(|(idx, s)| (s.id.as_str(), idx))
                        .collect();
                    let mut next_styles: Vec<ParagraphStyle> = src.paragraph_styles.clone();
                    for s in &st.paragraph_styles {
                        if !existing.is_empty() && !next_styles.iter().any(|n| n.id == s.id) {
                            next_styles.push(s.clone());
                        }
                    }
                    st.paragraph_styles = next_styles;
                    let json = serde_json::to_vec_pretty(st).map_err(|e| e.to_string())?;
                    fs::write(&chapter_paths[&ch.id], json).map_err(|e| e.to_string())?;
                    synced += 1;
                }
            }
            println!("[Recto CLI] Synchronized {style_count} styles across {synced} chapter(s).");
        }
        "toc" => {
            let assembled = assemble_book(&mut book, &chapter_states)?;
            let headings = publication_headings(&assembled);
            println!(
                "[Recto CLI] Generated {} TOC entries across {} chapter(s):",
                headings.len(),
                book.chapters.len()
            );
            for h in &headings {
                println!("  - Page {}: {}", h.page_number, h.title);
            }
        }
        "spine" => {
            let assembled = assemble_book(&mut book, &chapter_states)?;
            let pages: u32 = assembled.spreads.iter().map(|s| s.pages.len() as u32).sum();
            let metrics = calculate_cover_spine_metrics(&CoverSpineConfig {
                page_count: pages,
                stock_preset: PaperStockPreset::White60lb,
                custom_caliper_mm: None,
                trim_width_mm: assembled.settings.width_mm,
                trim_height_mm: assembled.settings.height_mm,
                binding_type: BindingType::PaperbackPerfect,
                bleed_mm: Some(assembled.settings.bleed_mm),
                french_flap_width_mm: None,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&metrics).map_err(|e| e.to_string())?
            );
        }
        "build" => {
            let assembled = assemble_book(&mut book, &chapter_states)?;
            let out_dest = PathBuf::from(output_path.unwrap_or_else(|| {
                let stem = book_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("book");
                book_dir
                    .join(format!("{stem}.pdf"))
                    .to_string_lossy()
                    .into_owned()
            }));
            let fonts = FontManager::new();
            fonts.restore_fonts(assembled.embedded_fonts.as_deref().unwrap_or(&[]));
            let pdf = export_document_to_pdf_bytes(
                &assembled,
                &PdfExportOptions {
                    include_bleed: bleed,
                    include_crop_marks: crop_marks,
                    include_registration_marks: registration,
                    include_color_bars: color_bars,
                    ..Default::default()
                },
                &fonts,
            )?;
            fs::write(&out_dest, &pdf.bytes).map_err(|e| e.to_string())?;
            println!(
                "[Recto CLI] Compiled unified book ({} pages, {} bytes) -> {}",
                pdf.page_count,
                pdf.bytes.len(),
                out_dest.display()
            );
        }
        other => return Err(format!("Unknown book subcommand: {other}")),
    }
    Ok(())
}

fn run_preflight(args: &[String]) -> Result<(), String> {
    let as_json = args.iter().any(|a| a == "--json");
    let Some(file) = args.iter().find(|a| !a.starts_with('-')) else {
        return Err("Specify an input .recto or .json file.".into());
    };
    let state = load_project_from_disk(Path::new(file))?;
    let issues = run_editor_preflight(&state);
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&issues).map_err(|e| e.to_string())?
        );
    } else if issues.is_empty() {
        println!("[Recto CLI] Preflight passed: 0 issues.");
    } else {
        for iss in &issues {
            println!(
                "  [{}] {}: {} (Page {})",
                iss.severity.to_ascii_uppercase(),
                iss.code,
                iss.message,
                iss.page_number.unwrap_or(1)
            );
        }
    }
    Ok(())
}

fn run_inspect(args: &[String]) -> Result<(), String> {
    let Some(file) = args.first() else {
        return Err("Specify a .recto, .json, or .pdf file to inspect.".into());
    };
    let path = Path::new(file);
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "pdf" {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let info = inspect_delivery_pdf(&bytes, 0, 50)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?
        );
    } else {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_PROJECT_BYTES {
            return Err("File exceeds 32 MiB inspect limit.".into());
        }
        let st = load_project_from_disk(path)?;
        let pages: usize = st.spreads.iter().map(|s| s.pages.len()).sum();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "title": st.settings.title,
                "sha256": sha256_hex(&bytes),
                "trimMm": [st.settings.width_mm, st.settings.height_mm],
                "spreads": st.spreads.len(),
                "pages": pages,
                "headings": publication_headings(&st).len(),
            }))
            .map_err(|e| e.to_string())?
        );
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args = expand_equals_flags(&std::env::args().skip(1).collect::<Vec<_>>());
    let Some(cmd) = args.first().map(String::as_str) else {
        print_help();
        return Ok(());
    };
    match cmd {
        "--version" | "-v" | "version" => {
            println!(
                "Recto Studio CLI v{} (100% Pure Rust)",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        "build" => run_build(&args[1..]),
        "render" => run_render(&args[1..]),
        "compile" => run_compile(&args[1..]),
        "book" => run_book(&args[1..]),
        "preflight" => run_preflight(&args[1..]),
        "inspect" => run_inspect(&args[1..]),
        "mcp" => {
            let mut ws: Option<String> = None;
            let mut allow_write = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--workspace" => {
                        i += 1;
                        ws = Some(args.get(i).ok_or("--workspace requires a folder")?.clone());
                    }
                    "--allow-write" => allow_write = true,
                    "--help" | "-h" => {
                        println!("recto mcp --workspace <folder> [--allow-write]");
                        return Ok(());
                    }
                    other => return Err(format!("Unknown mcp option: {other}")),
                }
                i += 1;
            }
            let dir = ws.ok_or("Provide --workspace <folder>.")?;
            mcp::serve(Path::new(&dir), allow_write)
        }
        other => {
            print_help();
            Err(format!("Unknown command: {other}"))
        }
    }
}

fn main() -> ExitCode {
    if let Err(err) = run() {
        eprintln!("Error: {err}");
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
