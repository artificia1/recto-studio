use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use recto_core::model::types::{
    CanvasElement, ImageElement, ParagraphStyle, ProjectState, ShapeElement, StoryContent,
    TableElement, TextElement, VectorPathElement,
};
use recto_layout::color::rgb_color;
use recto_layout::fonts::{decode_base64, FontManager};
use recto_layout::knuth_plass::format_open_type_text;
use recto_layout::story_layout::{
    layout_content_tables, layout_story_paragraphs, resolve_paragraph_style, resolve_run_style,
    StoryLayoutOptions,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use crate::pdf_export::escape_xml;

#[derive(Debug, Clone, Default)]
pub struct EpubExportOptions {
    pub fixed_layout: bool,
    pub strict: bool,
}

fn css_safe_color(value: Option<&str>) -> String {
    let Some(raw) = value.map(str::trim) else {
        return "transparent".into();
    };
    if raw.is_empty() || raw.eq_ignore_ascii_case("transparent") || raw.eq_ignore_ascii_case("none")
    {
        return "transparent".into();
    }
    if let Some([r, g, b]) = rgb_color(raw) {
        return format!("rgb({r},{g},{b})");
    }
    if let Some(cmyk) = recto_layout::color::explicit_cmyk(raw) {
        let k = 1.0 - cmyk[3] / 100.0;
        let r = (255.0 * (1.0 - cmyk[0] / 100.0) * k).round() as u8;
        let g = (255.0 * (1.0 - cmyk[1] / 100.0) * k).round() as u8;
        let b = (255.0 * (1.0 - cmyk[2] / 100.0) * k).round() as u8;
        return format!("rgb({r},{g},{b})");
    }
    raw.to_string()
}

fn valid_bcp47_lang(lang: &str) -> bool {
    let mut parts = lang.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if !(2..=8).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    parts.all(|p| !p.is_empty() && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn write_epub_zip(files: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        // OCF requires mimetype at offset 0, uncompressed, with zero extra field bytes.
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(DateTime::default());
        let deflated = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default());

        for (name, bytes) in files {
            let opts = if *name == "mimetype" {
                stored
            } else {
                deflated
            };
            zip.start_file(*name, opts).map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

pub fn generate_epub_bytes(
    state: &ProjectState,
    options: &EpubExportOptions,
    fonts: &FontManager,
) -> Result<Vec<u8>, String> {
    let language = state.settings.language.as_deref().unwrap_or("en");
    if !valid_bcp47_lang(language) {
        return Err("Choose a valid publication language, such as en, de or en-US.".into());
    }
    let title = if state.settings.title.trim().is_empty() {
        "Recto Publication"
    } else {
        state.settings.title.trim()
    };
    let identifier = state
        .settings
        .identifier
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("urn:uuid:00000000-0000-4000-8000-000000000001");

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    entries.push(("mimetype".into(), b"application/epub+zip".to_vec()));
    entries.push((
        "META-INF/container.xml".into(),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#
            .as_bytes()
            .to_vec(),
    ));

    let mut manifest_items = Vec::new();
    let mut spine_refs = Vec::new();
    let mut font_css = String::new();

    for (idx, font) in state
        .embedded_fonts
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .enumerate()
    {
        let lower = font.file_name.to_ascii_lowercase();
        let (ext, mime) = if lower.ends_with(".otf") {
            ("otf", "font/otf")
        } else if lower.ends_with(".woff2") {
            ("woff2", "font/woff2")
        } else if lower.ends_with(".woff") {
            ("woff", "font/woff")
        } else {
            ("ttf", "font/ttf")
        };
        let b64 = font
            .data
            .split_once("base64,")
            .map_or(font.data.as_str(), |(_, b)| b);
        if let Ok(raw) = decode_base64(b64) {
            let href = format!("fonts/font-{idx}.{ext}");
            entries.push((format!("OEBPS/{href}"), raw));
            manifest_items.push(format!(
                r#"    <item id="font-{idx}" href="{href}" media-type="{mime}"/>"#
            ));
            let _ = writeln!(
                font_css,
                r#"@font-face {{ font-family: "{}"; src: url("{href}"); }}"#,
                escape_xml(&font.family)
            );
        }
    }

    let css = format!(
        "@namespace epub \"http://www.idpf.org/2007/ops\";\n{font_css}\nbody {{ margin: 5% 8%; font-family: Georgia, serif; line-height: 1.5; color: #1a1a1a; }}\nh1, h2, h3 {{ font-weight: 700; margin: 1.2em 0 0.4em; }}\np {{ margin: 0 0 0.8em 0; }}\ntable {{ border-collapse: collapse; width: 100%; margin: 1em 0; }}\nth, td {{ border: 1px solid #d1d5db; padding: 0.4em 0.6em; }}\n"
    );
    entries.push(("OEBPS/styles.css".into(), css.into_bytes()));
    manifest_items.push(r#"    <item id="css" href="styles.css" media-type="text/css"/>"#.into());

    let mut toc_links = Vec::new();
    let mut image_idx = 0usize;
    let mut seen_images: HashMap<std::sync::Arc<str>, String> = HashMap::new();

    if options.fixed_layout {
        let w_px = (state.settings.width_mm * 96.0 / 25.4).round() as u32;
        let h_px = (state.settings.height_mm * 96.0 / 25.4).round() as u32;
        for spread in &state.spreads {
            for page in &spread.pages {
                let fname = format!("page-{}.xhtml", page.page_number);
                let mut body = format!(
                    "<div style=\"position:relative;width:{}mm;height:{}mm;overflow:hidden\">",
                    state.settings.width_mm, state.settings.height_mm
                );
                let mut has_svg = false;
                let char_styles = state.character_styles.as_deref().unwrap_or(&[]);
                let mut page_els: Vec<&CanvasElement> = spread
                    .elements
                    .iter()
                    .filter(|e| e.page_id() == page.id)
                    .collect();
                page_els.sort_by_key(|e| match e {
                    CanvasElement::Text(x) => x.z_index,
                    CanvasElement::Image(x) => x.z_index,
                    CanvasElement::Shape(x) => x.z_index,
                    CanvasElement::Table(x) => x.z_index,
                    CanvasElement::Path(x) => x.z_index,
                });

                for el in page_els {
                    match el {
                        CanvasElement::Text(t) => {
                            if t.pasteboard.unwrap_or(false) || t.editorial_only.unwrap_or(false) {
                                continue;
                            }
                            let content = story_for_frame(t);
                            let layout = layout_story_paragraphs(
                                &content.paragraphs,
                                t,
                                &state.paragraph_styles,
                                char_styles,
                                fonts,
                                0.0,
                                &StoryLayoutOptions::default(),
                            );
                            let _ = write!(
                                body,
                                "<div style=\"position:absolute;left:{}mm;top:{}mm;width:{}mm;height:{}mm\">",
                                t.x, t.y, t.width, t.height
                            );
                            for line in &layout.lines {
                                for seg in &line.segments {
                                    let _ = write!(
                                        body,
                                        "<span style=\"position:absolute;left:{}mm;top:{}mm;font-size:{}pt;color:{}\">{}</span>",
                                        seg.x,
                                        line.y,
                                        seg.style.font_size_pt,
                                        css_safe_color(Some(&seg.style.color)),
                                        escape_xml(&seg.text)
                                    );
                                }
                            }
                            body.push_str("</div>");
                        }
                        CanvasElement::Shape(s) => {
                            if s.pasteboard.unwrap_or(false) || s.editorial_only.unwrap_or(false) {
                                continue;
                            }
                            has_svg = true;
                            body.push_str(&render_shape_svg(s));
                        }
                        CanvasElement::Path(p) => {
                            if p.pasteboard.unwrap_or(false) || p.editorial_only.unwrap_or(false) {
                                continue;
                            }
                            has_svg = true;
                            body.push_str(&render_path_svg(p));
                        }
                        CanvasElement::Image(img) => {
                            if img.pasteboard.unwrap_or(false)
                                || img.editorial_only.unwrap_or(false)
                            {
                                continue;
                            }
                            if let Some(href) = stage_epub_image(
                                img,
                                &mut seen_images,
                                &mut image_idx,
                                &mut entries,
                                &mut manifest_items,
                            ) {
                                let alt = escape_xml(img.alt_text.as_deref().unwrap_or(""));
                                let _ = write!(
                                    body,
                                    "<img src=\"{href}\" alt=\"{alt}\" style=\"position:absolute;left:{}mm;top:{}mm;width:{}mm;height:{}mm;object-fit:contain\"/>",
                                    img.x, img.y, img.width, img.height
                                );
                            }
                        }
                        CanvasElement::Table(tbl) => {
                            let _ = write!(
                                body,
                                "<div style=\"position:absolute;left:{}mm;top:{}mm;width:{}mm;height:{}mm\">{}</div>",
                                tbl.x, tbl.y, tbl.width, tbl.height, render_table_xhtml(tbl, fonts)
                            );
                        }
                    }
                }
                body.push_str("</div>");
                let xhtml = wrap_xhtml(title, language, Some((w_px, h_px)), &body);
                entries.push((format!("OEBPS/{fname}"), xhtml.into_bytes()));
                let props = if has_svg { " properties=\"svg\"" } else { "" };
                let item_id = format!("page-{}", page.page_number);
                manifest_items.push(format!(
                    r#"    <item id="{item_id}" href="{fname}" media-type="application/xhtml+xml"{props}/>"#
                ));
                spine_refs.push(format!(r#"    <itemref idref="{item_id}"/>"#));
                toc_links.push((fname, format!("Page {}", page.page_number)));
            }
        }
    } else {
        // Reflowable EPUB 3 chapter assembly preserving headings (h1..h6), strong, em, tables, and figures.
        let mut chapters: Vec<(String, String, String, bool)> = Vec::new();
        let mut current_html = String::new();
        let mut current_title = title.to_string();
        let mut current_svg = false;
        let mut emitted_frames = HashSet::new();

        for spread in &state.spreads {
            for el in &spread.elements {
                match el {
                    CanvasElement::Text(t) => {
                        if t.pasteboard.unwrap_or(false)
                            || t.editorial_only.unwrap_or(false)
                            || t.nonprinting.unwrap_or(false)
                            || t.prev_frame_id.is_some()
                        {
                            continue;
                        }
                        if !emitted_frames.insert(t.id.clone()) {
                            continue;
                        }
                        let content = story_for_frame(t);
                        for (pi, para) in content.paragraphs.iter().enumerate() {
                            let tag = epub_tag_for_paragraph(
                                para.style_id.as_deref().or(t.paragraph_style_id.as_deref()),
                                &state.paragraph_styles,
                                t.reading_role.as_deref(),
                                pi,
                                &t.font_size_pt,
                            );
                            let mut inner = String::new();
                            let pstyle = resolve_paragraph_style(para, &state.paragraph_styles);
                            let char_styles = state.character_styles.as_deref().unwrap_or(&[]);
                            for run in &para.runs {
                                let rs = resolve_run_style(t, &pstyle, run, char_styles);
                                let formatted =
                                    format_open_type_text(&run.text, t.open_type_features.as_ref());
                                let esc = escape_xml(&formatted);
                                match (rs.bold, rs.italic) {
                                    (true, true) => {
                                        let _ = write!(inner, "<strong><em>{esc}</em></strong>");
                                    }
                                    (true, false) => {
                                        let _ = write!(inner, "<strong>{esc}</strong>");
                                    }
                                    (false, true) => {
                                        let _ = write!(inner, "<em>{esc}</em>");
                                    }
                                    (false, false) => inner.push_str(&esc),
                                }
                            }
                            if tag == "h1" && !current_html.is_empty() {
                                let idx = chapters.len() + 1;
                                chapters.push((
                                    format!("chapter-{idx}.xhtml"),
                                    current_title.clone(),
                                    std::mem::take(&mut current_html),
                                    std::mem::replace(&mut current_svg, false),
                                ));
                                current_title = strip_xml_tags(&inner);
                            } else if tag == "h1" && current_html.is_empty() {
                                current_title = strip_xml_tags(&inner);
                            }
                            if !inner.trim().is_empty() {
                                let _ = writeln!(current_html, "<{tag}>{inner}</{tag}>");
                            }
                        }
                    }
                    CanvasElement::Table(tbl) => {
                        if !tbl.pasteboard.unwrap_or(false) {
                            current_html.push_str(&render_table_xhtml(tbl, fonts));
                        }
                    }
                    CanvasElement::Image(img) => {
                        if !img.pasteboard.unwrap_or(false) && !img.decorative.unwrap_or(false) {
                            if let Some(href) = stage_epub_image(
                                img,
                                &mut seen_images,
                                &mut image_idx,
                                &mut entries,
                                &mut manifest_items,
                            ) {
                                let alt = escape_xml(
                                    img.alt_text
                                        .as_deref()
                                        .filter(|s| !s.trim().is_empty())
                                        .unwrap_or("Illustration"),
                                );
                                let _ = writeln!(
                                    current_html,
                                    "<figure><img src=\"{href}\" alt=\"{alt}\" style=\"max-width:100%;height:auto\"/></figure>"
                                );
                            }
                        }
                    }
                    CanvasElement::Shape(s) => {
                        if !s.pasteboard.unwrap_or(false) && !s.decorative.unwrap_or(false) {
                            current_svg = true;
                            current_html.push_str(&render_shape_svg(s));
                        }
                    }
                    CanvasElement::Path(p) => {
                        if !p.pasteboard.unwrap_or(false) && !p.decorative.unwrap_or(false) {
                            current_svg = true;
                            current_html.push_str(&render_path_svg(p));
                        }
                    }
                }
            }
        }

        if current_html.trim().is_empty() {
            current_html.push_str(&format!("<p>{}</p>", escape_xml(title)));
        }
        let idx = chapters.len() + 1;
        chapters.push((
            format!("chapter-{idx}.xhtml"),
            current_title,
            current_html,
            current_svg,
        ));

        for (i, (fname, ctitle, html, has_svg)) in chapters.into_iter().enumerate() {
            let xhtml = wrap_xhtml(&ctitle, language, None, &html);
            entries.push((format!("OEBPS/{fname}"), xhtml.into_bytes()));
            let item_id = format!("chapter-{}", i + 1);
            let props = if has_svg { " properties=\"svg\"" } else { "" };
            manifest_items.push(format!(
                r#"    <item id="{item_id}" href="{fname}" media-type="application/xhtml+xml"{props}/>"#
            ));
            spine_refs.push(format!(r#"    <itemref idref="{item_id}"/>"#));
            toc_links.push((fname, ctitle));
        }
    }

    let nav_items: String = toc_links
        .iter()
        .map(|(href, label)| {
            format!(
                "      <li><a href=\"{}\">{}</a></li>\n",
                escape_xml(href),
                escape_xml(label)
            )
        })
        .collect();
    let nav_xhtml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head><meta charset="UTF-8"/><title>Table of Contents</title><link rel="stylesheet" type="text/css" href="styles.css"/></head>
<body>
  <nav epub:type="toc" id="toc">
    <h1>Contents</h1>
    <ol>
{nav_items}    </ol>
  </nav>
</body>
</html>"#,
        lang = escape_xml(language),
        nav_items = nav_items
    );
    entries.push(("OEBPS/toc.xhtml".into(), nav_xhtml.into_bytes()));
    manifest_items.push(
        r#"    <item id="nav" href="toc.xhtml" media-type="application/xhtml+xml" properties="nav"/>"#.into(),
    );

    let fxl_meta = if options.fixed_layout {
        "\n    <meta property=\"rendition:layout\">pre-paginated</meta>\n    <meta property=\"rendition:spread\">auto</meta>"
    } else {
        ""
    };
    let opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="pub-id" xml:lang="{lang}">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="pub-id">{id}</dc:identifier>
    <dc:title>{title}</dc:title>
    <dc:language>{lang}</dc:language>
    <dc:creator>{author}</dc:creator>
    <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>{fxl_meta}
  </metadata>
  <manifest>
{manifest}
  </manifest>
  <spine>
{spine}
  </spine>
</package>"#,
        lang = escape_xml(language),
        id = escape_xml(identifier),
        title = escape_xml(title),
        author = escape_xml(state.settings.author.as_deref().unwrap_or("Recto Studio")),
        manifest = manifest_items.join("\n"),
        spine = spine_refs.join("\n"),
    );
    entries.push(("OEBPS/package.opf".into(), opf.into_bytes()));

    let refs: Vec<(&str, Vec<u8>)> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    write_epub_zip(&refs)
}

fn stage_epub_image(
    img: &ImageElement,
    seen: &mut HashMap<std::sync::Arc<str>, String>,
    counter: &mut usize,
    entries: &mut Vec<(String, Vec<u8>)>,
    manifest: &mut Vec<String>,
) -> Option<String> {
    if img.src.is_empty() {
        return None;
    }
    if let Some(existing) = seen.get(&img.src) {
        return Some(existing.clone());
    }
    let (ext, mime, raw) = if let Some((hdr, b64)) = img.src.split_once("base64,") {
        let bytes = decode_base64(b64).ok()?;
        if hdr.contains("png") {
            ("png", "image/png", bytes)
        } else if hdr.contains("webp") {
            ("webp", "image/webp", bytes)
        } else if hdr.contains("svg") {
            ("svg", "image/svg+xml", bytes)
        } else {
            ("jpg", "image/jpeg", bytes)
        }
    } else if let Ok(disk) = std::fs::read(img.src.as_ref()) {
        ("png", "image/png", disk)
    } else {
        return None;
    };
    *counter += 1;
    let href = format!("images/img-{counter}.{ext}");
    entries.push((format!("OEBPS/{href}"), raw));
    manifest.push(format!(
        r#"    <item id="img-{counter}" href="{href}" media-type="{mime}"/>"#
    ));
    seen.insert(img.src.clone(), href.clone());
    Some(href)
}

fn story_for_frame(t: &TextElement) -> StoryContent {
    t.text_content
        .clone()
        .or_else(|| t.story_content.clone())
        .unwrap_or_else(|| {
            recto_core::story::plain_story(
                t.raw_story_text.as_deref().unwrap_or(&t.text),
                t.paragraph_style_id.as_deref(),
            )
        })
}

fn epub_tag_for_paragraph(
    style_id: Option<&str>,
    styles: &[ParagraphStyle],
    reading_role: Option<&str>,
    para_idx: usize,
    font_size_pt: &f64,
) -> &'static str {
    let tag = style_id
        .and_then(|sid| styles.iter().find(|s| s.id == sid))
        .and_then(|s| s.pdf_tag.as_deref())
        .or(reading_role);
    match tag {
        Some("H1") => "h1",
        Some("H2") => "h2",
        Some("H3") => "h3",
        Some("H4") => "h4",
        Some("BlockQuote") => "blockquote",
        _ if para_idx == 0 && *font_size_pt >= 20.0 => "h1",
        _ => "p",
    }
}

fn render_table_xhtml(tbl: &TableElement, fonts: &FontManager) -> String {
    let (frames, _) = layout_content_tables(std::slice::from_ref(tbl), fonts);
    let Some(layout) = frames.first() else {
        return String::new();
    };
    let mut out = String::from("<table><tbody>");
    for row in &layout.rows {
        out.push_str("<tr>");
        let cell_tag = if row.kind == "header" { "th" } else { "td" };
        for cellbox in &row.cells {
            let txt = cellbox
                .lines
                .iter()
                .map(|l| escape_xml(l))
                .collect::<Vec<_>>()
                .join("<br/>");
            let _ = write!(out, "<{cell_tag}>{txt}</{cell_tag}>");
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
    out
}

fn render_shape_svg(s: &ShapeElement) -> String {
    let fill = css_safe_color(Some(&s.fill_color));
    let stroke = css_safe_color(Some(&s.stroke_color));
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}mm\" height=\"{}mm\"><rect width=\"{}\" height=\"{}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{}\"/></svg>",
        s.width, s.height, s.width, s.height, s.width, s.height, s.stroke_width_mm
    )
}

fn render_path_svg(p: &VectorPathElement) -> String {
    if p.nodes.is_empty() {
        return String::new();
    }
    let mut d = format!("M{:.2},{:.2}", p.nodes[0].x, p.nodes[0].y);
    let segs = if p.closed {
        p.nodes.len()
    } else {
        p.nodes.len() - 1
    };
    for i in 0..segs {
        let a = &p.nodes[i];
        let b = &p.nodes[(i + 1) % p.nodes.len()];
        if a.handle_out.is_some() || b.handle_in.is_some() {
            let c1x = a.x + a.handle_out.as_ref().map_or(0.0, |h| h.x);
            let c1y = a.y + a.handle_out.as_ref().map_or(0.0, |h| h.y);
            let c2x = b.x + b.handle_in.as_ref().map_or(0.0, |h| h.x);
            let c2y = b.y + b.handle_in.as_ref().map_or(0.0, |h| h.y);
            let _ = write!(
                d,
                " C{c1x:.2},{c1y:.2} {c2x:.2},{c2y:.2} {:.2},{:.2}",
                b.x, b.y
            );
        } else {
            let _ = write!(d, " L{:.2},{:.2}", b.x, b.y);
        }
    }
    if p.closed {
        d.push('Z');
    }
    let fill = css_safe_color(Some(&p.fill_color));
    let stroke = css_safe_color(Some(&p.stroke_color));
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}mm\" height=\"{}mm\"><path d=\"{d}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{}\"/></svg>",
        p.width.max(1.0), p.height.max(1.0), p.width, p.height, p.stroke_width_mm
    )
}

fn wrap_xhtml(title: &str, language: &str, viewport: Option<(u32, u32)>, body: &str) -> String {
    let vp_meta = viewport
        .map(|(w, h)| format!("<meta name=\"viewport\" content=\"width={w}, height={h}\"/>"))
        .unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head><meta charset="UTF-8"/>{vp_meta}<title>{title}</title><link rel="stylesheet" type="text/css" href="styles.css"/></head>
<body>
{body}
</body>
</html>"#,
        lang = escape_xml(language),
        title = escape_xml(title),
        vp_meta = vp_meta,
        body = body,
    )
}

fn strip_xml_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}
