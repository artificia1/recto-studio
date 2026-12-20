use std::fmt::Write as _;
use std::io::{BufWriter, Cursor, Seek, Write as _};

use recto_core::model::types::{CanvasElement, ProjectState};
use recto_core::preflight::run_editor_preflight;
use recto_layout::fonts::{decode_base64, FontManager};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::pdf_export::{export_document_to_pdf_bytes, PdfExportOptions};

pub fn generate_instructions_report(state: &ProjectState) -> String {
    let total_pages: usize = state.spreads.iter().map(|s| s.pages.len()).sum();
    let issues = run_editor_preflight(state);
    let preflight_summary = if issues.is_empty() {
        "  No issues found by the package reference/asset audit. Review the included PDF and obtain printer approval; this is not conformance certification.".to_string()
    } else {
        issues
            .iter()
            .map(|i| {
                format!(
                    "  [{}] {}: {} (Page {})",
                    i.severity.to_ascii_uppercase(),
                    i.code,
                    i.message,
                    i.page_number.unwrap_or(1)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut report = String::new();
    let _ = writeln!(report, "RECTO STUDIO — PRINT PACKAGE HANDOFF");
    let _ = writeln!(report, "Title: {}", state.settings.title);
    let _ = writeln!(
        report,
        "Trim Size: {} x {} mm | Bleed: {} mm | Pages: {total_pages}",
        state.settings.width_mm, state.settings.height_mm, state.settings.bleed_mm
    );
    let _ = writeln!(
        report,
        "Note: Included print-ready PDF is a working prepress handoff (not certified PDF/X unless exported with an ICC profile)."
    );
    let _ = writeln!(report, "\nPreflight Audit:\n{preflight_summary}");
    report
}

pub fn export_print_package_zip(
    state: &ProjectState,
    fonts: &FontManager,
) -> Result<Vec<u8>, String> {
    let mut output = Cursor::new(Vec::new());
    write_print_package_zip(state, fonts, &mut output)?;
    Ok(output.into_inner())
}

pub fn write_print_package_zip(
    state: &ProjectState,
    fonts: &FontManager,
    output: impl std::io::Write + Seek,
) -> Result<(), String> {
    let slug: String = state
        .settings
        .title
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
    let slug = slug.trim_matches('-');
    let base_name = if slug.is_empty() { "publication" } else { slug };

    let pdf_opts = PdfExportOptions {
        include_bleed: true,
        include_crop_marks: true,
        include_registration_marks: true,
        include_color_bars: true,
        include_slug_text: true,
        ..Default::default()
    };
    let pdf = export_document_to_pdf_bytes(state, &pdf_opts, fonts)?;
    let instructions = generate_instructions_report(state);
    {
        let mut zip = ZipWriter::new(output);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        // The PDF already compresses its page streams and resources. Use a
        // fast outer pass to pick up repeated PDF syntax without recompressing
        // each stream at the same effort as the uncompressed project JSON.
        let pdf_opts = opts.compression_level(Some(1));

        zip.start_file(format!("{base_name}.pdf"), pdf_opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(&pdf.bytes).map_err(|e| e.to_string())?;
        drop(pdf);

        zip.start_file(format!("{base_name}.recto"), opts)
            .map_err(|e| e.to_string())?;
        {
            // Serialize in bounded chunks instead of feeding every JSON
            // token separately into the ZIP writer and deflate stream.
            let mut project = BufWriter::with_capacity(64 * 1024, &mut zip);
            serde_json::to_writer_pretty(&mut project, state).map_err(|e| e.to_string())?;
            project.flush().map_err(|e| e.to_string())?;
        }

        zip.start_file("Instructions.txt", opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(instructions.as_bytes())
            .map_err(|e| e.to_string())?;

        for (idx, font) in state
            .embedded_fonts
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .enumerate()
        {
            let b64 = font
                .data
                .split_once("base64,")
                .map_or(font.data.as_ref(), |(_, b)| b);
            if let Ok(raw) = decode_base64(b64) {
                let name = if font.file_name.trim().is_empty() {
                    format!("Fonts/font-{idx}.ttf")
                } else {
                    format!("Fonts/{}", font.file_name)
                };
                zip.start_file(name, opts).map_err(|e| e.to_string())?;
                zip.write_all(&raw).map_err(|e| e.to_string())?;
            }
        }

        let mut img_idx = 0usize;
        for spread in &state.spreads {
            for el in &spread.elements {
                if let CanvasElement::Image(img) = el {
                    if let Some((_, b64)) = img.src.split_once("base64,") {
                        if let Ok(raw) = decode_base64(b64) {
                            img_idx += 1;
                            let fname = img
                                .name
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("image-{img_idx}.bin"));
                            zip.start_file(format!("Links/{fname}"), opts)
                                .map_err(|e| e.to_string())?;
                            zip.write_all(&raw).map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(())
}
