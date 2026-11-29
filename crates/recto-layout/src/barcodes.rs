use qrcode::QrCode;
use serde::{Deserialize, Serialize};

const L_CODES: [&str; 10] = [
    "0001101", "0011001", "0010011", "0111101", "0100011", "0110001", "0101111", "0111011",
    "0110111", "0001011",
];
const G_CODES: [&str; 10] = [
    "0100111", "0110011", "0011011", "0100001", "0011101", "0111001", "0000101", "0010001",
    "0001001", "0010111",
];
const R_CODES: [&str; 10] = [
    "1110010", "1100110", "1101100", "1000010", "1011100", "1001110", "1010000", "1000100",
    "1001000", "1110100",
];
const PARITY_PATTERNS: [&str; 10] = [
    "LLLLLL", "LLGLGG", "LLGGLG", "LLGGGL", "LGLLGG", "LGGLLG", "LGGGLL", "LGLGLG", "LGLGGL",
    "LGGLGL",
];

pub fn ean13_check_digit(digits12: &str) -> Result<u8, String> {
    let bytes = digits12.as_bytes();
    if bytes.len() != 12 || !bytes.iter().all(u8::is_ascii_digit) {
        return Err("ISBN/EAN-13 requires 12 numeric digits.".into());
    }
    let sum: u32 = bytes
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let d = u32::from(b - b'0');
            if i % 2 == 0 {
                d
            } else {
                d * 3
            }
        })
        .sum();
    Ok(((10 - (sum % 10)) % 10) as u8)
}

pub type BarRect = (f64, f64, f64, f64);
pub type Ean13BarsResult = (String, Vec<BarRect>, f64, f64);

pub fn generate_ean13_bars(isbn: &str) -> Result<Ean13BarsResult, String> {
    let clean: String = isbn.chars().filter(char::is_ascii_digit).collect();
    if clean.len() != 12 && clean.len() != 13 {
        return Err("Provide a 12- or 13-digit ISBN / EAN-13 number.".into());
    }
    let check = ean13_check_digit(&clean[..12])?;
    let full13 = format!("{}{}", &clean[..12], check);
    let first = (full13.as_bytes()[0] - b'0') as usize;
    let parity = PARITY_PATTERNS[first].as_bytes();

    let mut bits = String::with_capacity(95);
    bits.push_str("101");
    for (i, &pat) in parity.iter().enumerate().take(6) {
        let d = (full13.as_bytes()[1 + i] - b'0') as usize;
        bits.push_str(if pat == b'L' { L_CODES[d] } else { G_CODES[d] });
    }
    bits.push_str("01010");
    for i in 0..6 {
        let d = (full13.as_bytes()[7 + i] - b'0') as usize;
        bits.push_str(R_CODES[d]);
    }
    bits.push_str("101");

    let bar_w = 1.0_f64;
    let bar_h = 50.0_f64;
    let guard_h = 56.0_f64;
    let quiet = 10.0_f64;
    let total_w = quiet * 2.0 + bits.len() as f64 * bar_w;
    let total_h = 70.0_f64;

    let mut bars = Vec::new();
    for (i, b) in bits.bytes().enumerate() {
        if b == b'1' {
            let guard = i < 3 || (45..50).contains(&i) || i >= bits.len() - 3;
            let h = if guard { guard_h } else { bar_h };
            bars.push((quiet + i as f64 * bar_w, 4.0, bar_w, h));
        }
    }
    Ok((full13, bars, total_w, total_h))
}

pub fn generate_ean13_svg(isbn: &str, show_text: bool) -> Result<String, String> {
    let (full13, bars, w, total_h) = generate_ean13_bars(isbn)?;
    let h = if show_text { total_h } else { 58.0 };
    let mut rects = String::new();
    for (x, y, bw, bh) in bars {
        rects.push_str(&format!(
            r##"<rect x="{x:.1}" y="{y:.1}" width="{bw:.1}" height="{bh:.1}" fill="#000000"/>"##
        ));
    }
    let formatted_isbn = format!(
        "ISBN {}-{}-{}-{}-{}",
        &full13[0..3],
        &full13[3..4],
        &full13[4..8],
        &full13[8..12],
        &full13[12..13]
    );
    let label = if show_text {
        format!(
            r##"<text x="{}" y="66" font-family="monospace" font-size="7.5" font-weight="bold" text-anchor="middle" fill="#000000">{formatted_isbn}</text>"##,
            w / 2.0
        )
    } else {
        String::new()
    };
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="100%" height="100%"><rect width="{w}" height="{h}" fill="#ffffff"/>{rects}{label}</svg>"##
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrMatrixResult {
    pub size: usize,
    pub modules: Vec<bool>,
}

pub fn generate_qr_matrix(text: &str) -> Result<QrMatrixResult, String> {
    let safe = if text.is_empty() { " " } else { text };
    let code = QrCode::with_error_correction_level(safe.as_bytes(), qrcode::EcLevel::M)
        .map_err(|e| format!("QR encode error: {e}"))?;
    let size = code.width();
    let mut modules = Vec::with_capacity(size * size);
    for r in 0..size {
        for c in 0..size {
            modules.push(code[(c, r)] == qrcode::Color::Dark);
        }
    }
    Ok(QrMatrixResult { size, modules })
}

pub fn generate_qr_svg(text: &str, size_mm: f64) -> Result<String, String> {
    let qr = generate_qr_matrix(text)?;
    let cell = 10usize;
    let quiet = 4usize;
    let vb = (qr.size + quiet * 2) * cell;
    let mut path = String::new();
    for r in 0..qr.size {
        for c in 0..qr.size {
            if qr.modules[r * qr.size + c] {
                let x = (c + quiet) * cell;
                let y = (r + quiet) * cell;
                path.push_str(&format!("M{x},{y}h{cell}v{cell}h-{cell}z "));
            }
        }
    }
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{size_mm}mm" height="{size_mm}mm" viewBox="0 0 {vb} {vb}"><rect width="100%" height="100%" fill="#ffffff"/><path d="{}" fill="#000000"/></svg>"##,
        path.trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_ean13_and_qr_svg() {
        let svg = generate_ean13_svg("9780143127741", true).unwrap();
        assert!(svg.contains("ISBN 978-0-1431-2774-1"));
        assert!(svg.contains("<rect"));

        let qr_svg = generate_qr_svg("https://recto.studio", 30.0).unwrap();
        assert!(qr_svg.contains("<path"));
        assert!(qr_svg.contains("width=\"30mm\""));
    }
}
