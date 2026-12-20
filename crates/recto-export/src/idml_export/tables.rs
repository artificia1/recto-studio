use super::*;
use recto_core::model::types::TableElement;
use recto_core::story::table_grid;

/// Validate before calling table_grid, which expects a rectangular matrix
/// and clamps spans for display. A handoff must not silently clip a merge.
pub fn table_issue(t: &TableElement) -> Option<&'static str> {
    if t.prev_frame_id.is_some() || t.next_frame_id.is_some() {
        return Some("Linked table frames require manual handoff");
    }
    let rows = t.rows as usize;
    let cols = t.cols as usize;
    if rows == 0
        || cols == 0
        || rows.saturating_mul(cols) > 250_000
        || t.cells.len() != rows
        || t.cells.iter().any(|row| row.len() != cols)
        || t.header_row_count > t.rows
        || t.footer_row_count.unwrap_or(0) > t.rows - t.header_row_count
    {
        return Some("Invalid or oversized table grid");
    }
    for (count, sizes, total) in [
        (rows, &t.row_heights_mm, t.height),
        (cols, &t.col_widths_mm, t.width),
    ] {
        if !total.is_finite()
            || total <= 0.
            || sizes
                .as_ref()
                .is_some_and(|v| v.len() != count || v.iter().any(|n| !n.is_finite() || *n <= 0.))
        {
            return Some("Invalid table dimensions");
        }
    }
    let mut used = vec![false; rows * cols];
    for (r, row) in t.cells.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if used[r * cols + c] {
                if !cell.text.is_empty() {
                    return Some("Merged table cell covers nonempty text");
                }
                continue;
            }
            let h = cell.row_span.unwrap_or(1) as usize;
            let w = cell.col_span.unwrap_or(1) as usize;
            if h == 0 || w == 0 || h > rows - r || w > cols - c {
                return Some("Invalid merged table cell");
            }
            for y in r..r + h {
                let slice = &mut used[y * cols + c..y * cols + c + w];
                if slice.contains(&true) {
                    return Some("Overlapping merged table cells");
                }
                slice.fill(true);
            }
        }
    }
    None
}

pub(super) fn xml(t: &TableElement, id: &str, swatches: &mut HashMap<String, String>) -> String {
    let header = t.header_row_count;
    let footer = t.footer_row_count.unwrap_or(0);
    let body = t.rows - header - footer;
    let cols = t.cols;
    let font = escape_xml(&t.font_family);
    let size = t.font_size_pt;
    let stroke = swatch_color_id(Some(&t.border_color), swatches);
    let weight = t.border_width_mm * MM_TO_PT;
    let pad = t.cell_padding_mm * MM_TO_PT;
    let mut xml = format!(
        r#"<idPkg:Story xmlns:idPkg="{IDML_NS}" DOMVersion="8.0"><Story Self="{id}"><ParagraphStyleRange><CharacterStyleRange><Table Self="{id}_grid" HeaderRowCount="{header}" FooterRowCount="{footer}" BodyRowCount="{body}" ColumnCount="{cols}">"#
    );
    for i in 0..t.rows as usize {
        let h = t
            .row_heights_mm
            .as_ref()
            .map_or(t.height / t.rows as f64, |v| v[i])
            * MM_TO_PT;
        let _ = write!(
            xml,
            r#"<Row Self="{id}_r{i}" Name="{i}" SingleRowHeight="{h:.8}"/>"#
        );
    }
    for i in 0..cols as usize {
        let w = t
            .col_widths_mm
            .as_ref()
            .map_or(t.width / cols as f64, |v| v[i])
            * MM_TO_PT;
        let _ = write!(
            xml,
            r#"<Column Self="{id}_c{i}" Name="{i}" SingleColumnWidth="{w:.8}"/>"#
        );
    }
    for g in table_grid(&t.cells).iter().flatten() {
        let (r, c, rs, cs) = (g.row, g.column, g.row_span, g.col_span);
        let cell = g.cell;
        let (fill, ink) = if r < header as usize {
            (
                Some(t.header_fill_color.as_str()),
                Some(t.header_text_color.as_str()),
            )
        } else if r >= (header + body) as usize {
            (
                t.footer_fill_color.as_deref(),
                t.footer_text_color.as_deref(),
            )
        } else if r % 2 == 1 {
            (t.alternate_row_color.as_deref(), None)
        } else {
            (None, None)
        };
        let fill = swatch_color_id(cell.fill_color.as_deref().or(fill), swatches);
        let ink = swatch_color_id(
            cell.text_color.as_deref().or(ink).or(Some("#000000")),
            swatches,
        );
        let align = justification(cell.align.as_deref().unwrap_or("left"));
        let vertical = match cell.vertical_align.as_deref() {
            Some("center" | "middle") => "CenterAlign",
            Some("bottom") => "BottomAlign",
            _ => "TopAlign",
        };
        let _ = write!(
            xml,
            r#"<Cell Self="{id}_{c}_{r}" Name="{c}:{r}" RowSpan="{rs}" ColumnSpan="{cs}" FillColor="{fill}" VerticalJustification="{vertical}""#
        );
        for side in ["Top", "Left", "Bottom", "Right"] {
            let _ = write!(
                xml,
                r#" {side}Inset="{pad:.8}" {side}EdgeStrokeColor="{stroke}" {side}EdgeStrokeWeight="{weight:.8}""#
            );
        }
        // Remember which fields inherit row defaults. The actual formatting
        // and contents remain ordinary IDML even if this hint is removed.
        let _ = write!(
            xml,
            r#"><?recto-cell {} {} {} {} {}?><ParagraphStyleRange Justification="{align}"><CharacterStyleRange PointSize="{size}" FillColor="{ink}"><Properties><AppliedFont type="string">{font}</AppliedFont></Properties>"#,
            cell.fill_color.is_some(),
            cell.text_color.is_some(),
            cell.align.is_some(),
            cell.vertical_align
                .as_deref()
                .filter(|s| matches!(*s, "top" | "middle" | "center" | "bottom"))
                .unwrap_or("none"),
            cell.is_header
                .map_or("none", |v| if v { "true" } else { "false" })
        );
        for (n, line) in cell.text.split('\n').enumerate() {
            if n != 0 {
                xml.push_str("<Br/>");
            }
            let _ = write!(xml, "<Content>{}</Content>", escape_xml(line));
        }
        xml.push_str("</CharacterStyleRange></ParagraphStyleRange></Cell>");
    }
    xml.push_str("</Table></CharacterStyleRange></ParagraphStyleRange></Story></idPkg:Story>");
    xml
}
