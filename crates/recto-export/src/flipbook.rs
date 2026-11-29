use std::fmt::Write as _;

use recto_core::model::types::{CanvasElement, ProjectState};
use recto_layout::color::rgb_color;

use crate::pdf_export::escape_xml;

const PX_PER_MM: f64 = 96.0 / 25.4;

fn html_color(c: &str) -> String {
    if let Some([r, g, b]) = rgb_color(c) {
        format!("rgb({r},{g},{b})")
    } else if let Some(cmyk) = recto_layout::color::explicit_cmyk(c) {
        let k = 1.0 - cmyk[3] / 100.0;
        let r = (255.0 * (1.0 - cmyk[0] / 100.0) * k).round() as u8;
        let g = (255.0 * (1.0 - cmyk[1] / 100.0) * k).round() as u8;
        let b = (255.0 * (1.0 - cmyk[2] / 100.0) * k).round() as u8;
        format!("rgb({r},{g},{b})")
    } else {
        c.to_string()
    }
}

pub fn generate_flipbook_html(state: &ProjectState) -> String {
    let w_px = (state.settings.width_mm * PX_PER_MM).round() as u32;
    let h_px = (state.settings.height_mm * PX_PER_MM).round() as u32;
    let title = escape_xml(&state.settings.title);

    let mut pages_html = String::new();
    let mut page_count = 0usize;

    for spread in &state.spreads {
        for page in &spread.pages {
            page_count += 1;
            let mut inner = String::new();
            let mut els: Vec<&CanvasElement> = spread
                .elements
                .iter()
                .filter(|el| el.page_id() == page.id)
                .collect();
            els.sort_by_key(|el| match el {
                CanvasElement::Text(x) => x.z_index,
                CanvasElement::Image(x) => x.z_index,
                CanvasElement::Shape(x) => x.z_index,
                CanvasElement::Table(x) => x.z_index,
                CanvasElement::Path(x) => x.z_index,
            });

            for el in els {
                match el {
                    CanvasElement::Text(t) => {
                        let txt = t
                            .text
                            .replace("{{page}}", &page.page_number.to_string())
                            .replace("{{title}}", &state.settings.title);
                        let _ = writeln!(
                            inner,
                            "<div style=\"position:absolute;left:{:.1}px;top:{:.1}px;width:{:.1}px;height:{:.1}px;font-size:{:.1}px;color:{};line-height:{};overflow:hidden\">{}</div>",
                            t.x * PX_PER_MM,
                            t.y * PX_PER_MM,
                            t.width * PX_PER_MM,
                            t.height * PX_PER_MM,
                            t.font_size_pt * 96.0 / 72.0,
                            html_color(&t.color),
                            t.line_height,
                            escape_xml(&txt).replace('\n', "<br/>")
                        );
                    }
                    CanvasElement::Image(img) => {
                        let _ = writeln!(
                            inner,
                            "<img src=\"{}\" alt=\"{}\" style=\"position:absolute;left:{:.1}px;top:{:.1}px;width:{:.1}px;height:{:.1}px;object-fit:contain\"/>",
                            escape_xml(&img.src),
                            escape_xml(img.alt_text.as_deref().unwrap_or("")),
                            img.x * PX_PER_MM,
                            img.y * PX_PER_MM,
                            img.width * PX_PER_MM,
                            img.height * PX_PER_MM,
                        );
                    }
                    CanvasElement::Shape(s) => {
                        let radius = if s.shape_kind == "ellipse" {
                            "50%"
                        } else {
                            "0"
                        };
                        let _ = writeln!(
                            inner,
                            "<div style=\"position:absolute;left:{:.1}px;top:{:.1}px;width:{:.1}px;height:{:.1}px;background:{};border:{}px solid {};border-radius:{radius}\"></div>",
                            s.x * PX_PER_MM,
                            s.y * PX_PER_MM,
                            s.width * PX_PER_MM,
                            s.height * PX_PER_MM,
                            html_color(&s.fill_color),
                            (s.stroke_width_mm * PX_PER_MM).round(),
                            html_color(&s.stroke_color),
                        );
                    }
                    CanvasElement::Table(tbl) => {
                        let mut rows_html = String::new();
                        for row in &tbl.cells {
                            rows_html.push_str("<tr>");
                            for cell in row {
                                let _ = write!(
                                    rows_html,
                                    "<td style=\"border:1px solid #cbd5e1;padding:4px\">{}</td>",
                                    escape_xml(&cell.text)
                                );
                            }
                            rows_html.push_str("</tr>");
                        }
                        let _ = writeln!(
                            inner,
                            "<table style=\"position:absolute;left:{:.1}px;top:{:.1}px;width:{:.1}px;border-collapse:collapse;font-size:{:.1}px\">{rows_html}</table>",
                            tbl.x * PX_PER_MM,
                            tbl.y * PX_PER_MM,
                            tbl.width * PX_PER_MM,
                            tbl.font_size_pt * 96.0 / 72.0,
                        );
                    }
                    CanvasElement::Path(p) => {
                        if !p.nodes.is_empty() {
                            let mut d = format!("M{:.1},{:.1}", p.nodes[0].x, p.nodes[0].y);
                            for n in &p.nodes[1..] {
                                let _ = write!(d, " L{:.1},{:.1}", n.x, n.y);
                            }
                            if p.closed {
                                d.push('Z');
                            }
                            let _ = writeln!(
                                inner,
                                "<svg style=\"position:absolute;left:{:.1}px;top:{:.1}px;width:{:.1}px;height:{:.1}px\" viewBox=\"0 0 {} {}\"><path d=\"{d}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"{}\"/></svg>",
                                p.x * PX_PER_MM,
                                p.y * PX_PER_MM,
                                p.width * PX_PER_MM,
                                p.height * PX_PER_MM,
                                p.width.max(1.0),
                                p.height.max(1.0),
                                html_color(&p.fill_color),
                                html_color(&p.stroke_color),
                                p.stroke_width_mm
                            );
                        }
                    }
                }
            }

            let _ = writeln!(
                pages_html,
                "<section class=\"page\" data-page=\"{}\">{inner}</section>",
                page_count
            );
        }
    }

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>{title}</title>
<style>
  body {{ margin: 0; background: #18181b; color: #f4f4f5; font-family: system-ui, sans-serif; display: flex; flex-direction: column; align-items: center; min-height: 100vh; }}
  header {{ padding: 12px 20px; display: flex; gap: 16px; align-items: center; }}
  .stage {{ position: relative; width: {w_px}px; height: {h_px}px; perspective: 1800px; }}
  .page {{ position: absolute; inset: 0; background: #ffffff; color: #111111; box-shadow: 0 20px 50px rgba(0,0,0,0.45); display: none; overflow: hidden; }}
  .page.active {{ display: block; }}
  button {{ background: #27272a; color: #fafafa; border: 1px solid #3f3f46; padding: 6px 14px; border-radius: 6px; cursor: pointer; }}
</style>
</head>
<body>
<header>
  <strong>{title}</strong>
  <button onclick="turn(-1)">Prev</button>
  <span id="indicator">1 / {page_count}</span>
  <button onclick="turn(1)">Next</button>
</header>
<main class="stage">{pages_html}</main>
<script>
  let cur = 0;
  const pages = Array.from(document.querySelectorAll('.page'));
  function show(i) {{
    cur = Math.max(0, Math.min(pages.length - 1, i));
    pages.forEach((p, idx) => p.classList.toggle('active', idx === cur));
    document.getElementById('indicator').textContent = (cur + 1) + ' / ' + pages.length;
  }}
  function turn(d) {{ show(cur + d); }}
  window.addEventListener('keydown', e => {{ if (e.key === 'ArrowRight') turn(1); if (e.key === 'ArrowLeft') turn(-1); }});
  show(0);
</script>
</body>
</html>"#
    )
}
