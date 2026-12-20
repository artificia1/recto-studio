use super::*;
use recto_core::model::types::{TableCell, TableElement};

fn count(node: Node<'_, '_>, name: &str, fallback: u32) -> Result<u32, String> {
    node.attribute(name).map_or(Ok(fallback), |s| {
        s.parse().map_err(|_| format!("Invalid IDML table {name}"))
    })
}
fn mm(node: Node<'_, '_>, name: &str) -> Option<f64> {
    let n = node.attribute(name)?.parse::<f64>().ok()?;
    (n.is_finite() && n >= 0.).then(|| (n * PT_TO_MM * 1e6).round() / 1e6)
}

pub(super) fn parse(
    doc: &Document<'_>,
    colors: &HashMap<String, String>,
) -> Result<Option<TableElement>, String> {
    let mut tables = doc.descendants().filter(|n| n.has_tag_name("Table"));
    let Some(node) = tables.next() else {
        return Ok(None);
    };
    if tables.next().is_some()
        || doc.descendants().any(|n| {
            n.has_tag_name("Content")
                && n.text().is_some_and(|s| !s.trim().is_empty())
                && !n.ancestors().any(|a| a == node)
        })
    {
        return Err("Mixed prose, multiple or nested IDML tables require separate stories".into());
    }
    let header = count(node, "HeaderRowCount", 0)?;
    let footer = count(node, "FooterRowCount", 0)?;
    let body = count(node, "BodyRowCount", 0)?;
    let rows = body
        .checked_add(header)
        .and_then(|v| v.checked_add(footer))
        .ok_or("Invalid table row count")?;
    let cols = count(node, "ColumnCount", 0)?;
    if cols == 0 || rows == 0 || rows.saturating_mul(cols) > 250_000 {
        return Err("Invalid or oversized IDML table".into());
    }
    let sizes = |tag: &str, key: &str, n: u32| -> Result<_, String> {
        let mut values = vec![0.; n as usize];
        for (i, item) in node.children().filter(|v| v.has_tag_name(tag)).enumerate() {
            let index = count(item, "Name", i as u32)? as usize;
            *values
                .get_mut(index)
                .ok_or("Invalid table dimension index")? = mm(item, key).unwrap_or_default();
        }
        Ok(values.iter().all(|v| *v > 0.).then_some(values))
    };
    let mut t = TableElement {
        rows,
        cols,
        header_row_count: header,
        footer_row_count: (footer > 0).then_some(footer),
        cells: vec![vec![TableCell::default(); cols as usize]; rows as usize],
        col_widths_mm: sizes("Column", "SingleColumnWidth", cols)?,
        row_heights_mm: sizes("Row", "SingleRowHeight", rows)?,
        opacity: 1.,
        font_family: "Times".into(),
        font_size_pt: 10.,
        ..Default::default()
    };
    let mut used = vec![false; (rows * cols) as usize];
    for (i, cell) in node
        .children()
        .filter(|n| n.has_tag_name("Cell"))
        .enumerate()
    {
        let (c, r) = cell
            .attribute("Name")
            .and_then(|s| s.split_once(':'))
            .and_then(|(c, r)| Some((c.parse::<u32>().ok()?, r.parse::<u32>().ok()?)))
            .ok_or("Invalid IDML table cell address")?;
        let h = count(cell, "RowSpan", 1)?;
        let w = count(cell, "ColumnSpan", 1)?;
        if r >= rows || c >= cols || h == 0 || w == 0 || h > rows - r || w > cols - c {
            return Err("Invalid IDML table cell span".into());
        }
        for y in r..r + h {
            for x in c..c + w {
                if std::mem::replace(&mut used[(y * cols + x) as usize], true) {
                    return Err("Overlapping IDML table cells".into());
                }
            }
        }
        let character = cell
            .descendants()
            .find(|n| n.has_tag_name("CharacterStyleRange"));
        let color = |n: Node<'_, '_>, key: &str| resolve_idml_color(n.attribute(key), None, colors);
        let fill = color(cell, "FillColor");
        let ink = character.map_or_else(|| "#000000".into(), |n| color(n, "FillColor"));
        if i == 0 {
            t.border_color = color(cell, "TopEdgeStrokeColor");
            t.border_width_mm = mm(cell, "TopEdgeStrokeWeight").unwrap_or_default();
            t.cell_padding_mm = mm(cell, "TopInset").unwrap_or_default();
            if let Some(ch) = character {
                t.font_family = child_prop(ch, "AppliedFont").unwrap_or(t.font_family);
                t.font_size_pt = ch
                    .attribute("PointSize")
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.)
                    .unwrap_or(10.);
            }
        }
        let hints = cell
            .children()
            .filter_map(|n| n.pi())
            .find(|pi| pi.target == "recto-cell")
            .and_then(|pi| pi.value)
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>();
        if r < header && c == 0 {
            t.header_fill_color = fill.clone();
            t.header_text_color = ink.clone();
        }
        if r >= header + body && c == 0 {
            t.footer_fill_color = Some(fill.clone());
            t.footer_text_color = Some(ink.clone());
        }
        if r >= header
            && r < header + body
            && r % 2 == 1
            && hints.first() == Some(&"false")
            && fill != "transparent"
        {
            t.alternate_row_color = Some(fill.clone());
        }
        let mut text = String::new();
        for n in cell.descendants() {
            if n.has_tag_name("Content") {
                text.push_str(n.text().unwrap_or(""));
            }
            if n.has_tag_name("Br") {
                text.push('\n');
            }
        }
        let justification = cell
            .descendants()
            .find_map(|n| n.attribute("Justification"));
        let align = match justification {
            Some("CenterAlign") => "center",
            Some("RightAlign") => "right",
            Some("LeftJustified") => "justify",
            _ => "left",
        };
        let vertical = match cell.attribute("VerticalJustification") {
            Some("CenterAlign") if hints.get(3) == Some(&"middle") => "middle",
            Some("CenterAlign") => "center",
            Some("BottomAlign") => "bottom",
            _ => "top",
        };
        t.cells[r as usize][c as usize] = TableCell {
            text,
            row_span: (h > 1).then_some(h),
            col_span: (w > 1).then_some(w),
            fill_color: (hints.first() != Some(&"false")).then_some(fill),
            text_color: (hints.get(1) != Some(&"false")).then_some(ink),
            align: (hints.get(2) != Some(&"false")).then(|| align.into()),
            vertical_align: (hints.get(3) != Some(&"none")).then(|| vertical.into()),
            is_header: hints.get(4).map_or(Some(r < header), |v| v.parse().ok()),
        };
    }
    if used.contains(&false) {
        return Err("Incomplete IDML table grid".into());
    }
    Ok(Some(t))
}
