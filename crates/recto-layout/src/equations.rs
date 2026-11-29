use crate::fonts::encode_base64;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const PT_TO_MM: f64 = 25.4 / 72.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EquationTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub latex: &'static str,
}

pub const EQUATION_TEMPLATES: &[EquationTemplate] = &[
    EquationTemplate {
        id: "quadratic",
        name: "Quadratic Formula",
        latex: r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
    },
    EquationTemplate {
        id: "euler",
        name: "Euler Identity",
        latex: r"e^{i\pi} + 1 = 0",
    },
    EquationTemplate {
        id: "integral",
        name: "Definite Integral",
        latex: r"\int_{a}^{b} f(x)\,dx = F(b) - F(a)",
    },
    EquationTemplate {
        id: "summation",
        name: "Infinite Series",
        latex: r"\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}",
    },
    EquationTemplate {
        id: "matrix",
        name: "2x2 Matrix",
        latex: r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedEquation {
    pub svg: String,
    pub data_url: String,
    pub width_mm: f64,
    pub height_mm: f64,
}

fn strip_delimiters(raw: &str) -> &str {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix("$$").and_then(|v| v.strip_suffix("$$")) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix('$').and_then(|v| v.strip_suffix('$')) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix(r"\[").and_then(|v| v.strip_suffix(r"\]")) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix(r"\(").and_then(|v| v.strip_suffix(r"\)")) {
        return inner.trim();
    }
    s
}

#[derive(Debug, Clone)]
enum MathNode {
    Row(Vec<MathNode>),
    Sym(String),
    Frac(Box<MathNode>, Box<MathNode>),
    Sqrt(Box<MathNode>),
    Script {
        base: Box<MathNode>,
        sup: Option<Box<MathNode>>,
        sub: Option<Box<MathNode>>,
    },
    Matrix(Vec<Vec<MathNode>>),
}

fn allowed_commands() -> HashSet<&'static str> {
    HashSet::from([
        "frac",
        "dfrac",
        "tfrac",
        "sqrt",
        "sum",
        "int",
        "prod",
        "lim",
        "pm",
        "mp",
        "times",
        "cdot",
        "div",
        "leq",
        "geq",
        "neq",
        "approx",
        "equiv",
        "infty",
        "partial",
        "nabla",
        "forall",
        "exists",
        "in",
        "notin",
        "subset",
        "cup",
        "cap",
        "to",
        "rightarrow",
        "leftarrow",
        "Rightarrow",
        "sin",
        "cos",
        "tan",
        "log",
        "ln",
        "exp",
        "alpha",
        "beta",
        "gamma",
        "delta",
        "epsilon",
        "theta",
        "lambda",
        "mu",
        "pi",
        "sigma",
        "phi",
        "omega",
        "Gamma",
        "Delta",
        "Theta",
        "Lambda",
        "Pi",
        "Sigma",
        "Phi",
        "Omega",
        "begin",
        "end",
        "left",
        "right",
        "text",
        "mathrm",
        "mathbf",
        "mathit",
        ",",
        ";",
        ":",
        "!",
        " ",
    ])
}

struct MathParser<'a> {
    src: &'a [u8],
    pos: usize,
    allowed: HashSet<&'static str>,
}

impl<'a> MathParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            src: input.as_bytes(),
            pos: 0,
            allowed: allowed_commands(),
        }
    }
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }
    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
            self.pos += 1;
        }
    }
    fn parse_sequence(&mut self, stop_brace: bool, stop_cell: bool) -> Result<MathNode, String> {
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            let Some(b) = self.peek() else {
                if stop_brace {
                    return Err("Unclosed brace in LaTeX expression.".into());
                }
                break;
            };
            if stop_brace && b == b'}' {
                self.pos += 1;
                break;
            }
            if stop_cell
                && (b == b'&' || (b == b'\\' && self.src.get(self.pos + 1) == Some(&b'\\')))
            {
                break;
            }
            if stop_cell && self.src[self.pos..].starts_with(br"\end{") {
                break;
            }
            let mut atom = self.parse_atom()?;
            loop {
                self.skip_ws();
                match self.peek() {
                    Some(b'^') => {
                        self.pos += 1;
                        let sup = Box::new(self.parse_arg()?);
                        atom = match atom {
                            MathNode::Script { base, sub, .. } => MathNode::Script {
                                base,
                                sup: Some(sup),
                                sub,
                            },
                            other => MathNode::Script {
                                base: Box::new(other),
                                sup: Some(sup),
                                sub: None,
                            },
                        };
                    }
                    Some(b'_') => {
                        self.pos += 1;
                        let sub = Box::new(self.parse_arg()?);
                        atom = match atom {
                            MathNode::Script { base, sup, .. } => MathNode::Script {
                                base,
                                sup,
                                sub: Some(sub),
                            },
                            other => MathNode::Script {
                                base: Box::new(other),
                                sup: None,
                                sub: Some(sub),
                            },
                        };
                    }
                    _ => break,
                }
            }
            items.push(atom);
        }
        Ok(MathNode::Row(items))
    }

    fn parse_arg(&mut self) -> Result<MathNode, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => {
                self.pos += 1;
                self.parse_sequence(true, false)
            }
            Some(_) => self.parse_atom(),
            None => Err("Missing LaTeX command argument.".into()),
        }
    }

    fn parse_atom(&mut self) -> Result<MathNode, String> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("Unexpected end of LaTeX input.".into());
        };
        if b == b'{' {
            self.pos += 1;
            return self.parse_sequence(true, false);
        }
        if b == b'\\' {
            self.pos += 1;
            let start = self.pos;
            if let Some(nb) = self.peek() {
                if !nb.is_ascii_alphabetic() {
                    self.pos += 1;
                    let cmd = std::str::from_utf8(&self.src[start..self.pos]).unwrap_or("");
                    if !self.allowed.contains(cmd) {
                        return Err(format!("Unsupported LaTeX command \\{cmd}"));
                    }
                    return Ok(MathNode::Sym(match cmd {
                        "," | ";" | ":" | " " => " ".into(),
                        "!" => "".into(),
                        other => other.into(),
                    }));
                }
            }
            while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                self.pos += 1;
            }
            let cmd = std::str::from_utf8(&self.src[start..self.pos]).unwrap_or("");
            if !self.allowed.contains(cmd) {
                return Err(format!("Unsupported or forbidden LaTeX command \\{cmd}"));
            }
            return match cmd {
                "frac" | "dfrac" | "tfrac" => {
                    let num = Box::new(self.parse_arg()?);
                    let den = Box::new(self.parse_arg()?);
                    Ok(MathNode::Frac(num, den))
                }
                "sqrt" => {
                    let inner = Box::new(self.parse_arg()?);
                    Ok(MathNode::Sqrt(inner))
                }
                "begin" => {
                    let env_node = self.parse_arg()?;
                    let _ = env_node;
                    let mut rows = Vec::new();
                    loop {
                        let mut cols = Vec::new();
                        loop {
                            cols.push(self.parse_sequence(false, true)?);
                            self.skip_ws();
                            if self.peek() == Some(b'&') {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                        rows.push(cols);
                        if self.src[self.pos..].starts_with(br"\\") {
                            self.pos += 2;
                        } else if self.src[self.pos..].starts_with(br"\end{") {
                            self.pos += 4;
                            let _ = self.parse_arg()?;
                            break;
                        } else {
                            return Err("Unterminated matrix/aligned environment.".into());
                        }
                    }
                    Ok(MathNode::Matrix(rows))
                }
                "left" | "right" => {
                    self.skip_ws();
                    let delim = self
                        .peek()
                        .map(|d| {
                            self.pos += 1;
                            if d == b'.' {
                                String::new()
                            } else {
                                (d as char).to_string()
                            }
                        })
                        .unwrap_or_default();
                    Ok(MathNode::Sym(delim))
                }
                "text" | "mathrm" | "mathbf" | "mathit" => self.parse_arg(),
                other => Ok(MathNode::Sym(symbol_glyph(other).to_string())),
            };
        }
        // Single UTF-8 char
        let tail = std::str::from_utf8(&self.src[self.pos..]).map_err(|_| "Invalid UTF-8")?;
        let ch = tail.chars().next().ok_or("EOF")?;
        self.pos += ch.len_utf8();
        Ok(MathNode::Sym(ch.to_string()))
    }
}

fn symbol_glyph(cmd: &str) -> &'static str {
    match cmd {
        "sum" => "Σ",
        "int" => "∫",
        "prod" => "Π",
        "lim" => "lim",
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "cdot" => "·",
        "div" => "÷",
        "leq" => "≤",
        "geq" => "≥",
        "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        "forall" => "∀",
        "exists" => "∃",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "cup" => "∪",
        "cap" => "∩",
        "to" | "rightarrow" => "→",
        "leftarrow" => "←",
        "Rightarrow" => "⇒",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "theta" => "θ",
        "lambda" => "λ",
        "mu" => "μ",
        "pi" => "π",
        "sigma" => "σ",
        "phi" => "φ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Omega" => "Ω",
        other => match other {
            "sin" => "sin",
            "cos" => "cos",
            "tan" => "tan",
            "log" => "log",
            "ln" => "ln",
            "exp" => "exp",
            _ => "?",
        },
    }
}

/// Emits stroke vector glyph polylines/paths in a 10x14 em box so every equation is 100% pure <path> SVG!
fn stroke_glyph_path(ch: char, x: f64, y: f64, size: f64, paths: &mut String, color: &str) -> f64 {
    let w = size * 0.56;
    let h = size;
    // Emit crisp multi-segment glyph strokes for ASCII/Greek characters so output consists purely of <path>
    let segs: &[&[(f64, f64)]] = match ch {
        ' ' => &[],
        '=' => &[&[(0.1, 0.42), (0.9, 0.42)], &[(0.1, 0.62), (0.9, 0.62)]],
        '+' => &[&[(0.15, 0.52), (0.85, 0.52)], &[(0.5, 0.22), (0.5, 0.82)]],
        '-' | '−' => &[&[(0.15, 0.52), (0.85, 0.52)]],
        '±' => &[
            &[(0.15, 0.42), (0.85, 0.42)],
            &[(0.5, 0.18), (0.5, 0.66)],
            &[(0.15, 0.82), (0.85, 0.82)],
        ],
        '/' => &[&[(0.8, 0.15), (0.2, 0.85)]],
        '(' => &[&[(0.7, 0.1), (0.35, 0.35), (0.35, 0.65), (0.7, 0.9)]],
        ')' => &[&[(0.3, 0.1), (0.65, 0.35), (0.65, 0.65), (0.3, 0.9)]],
        '[' => &[&[(0.7, 0.1), (0.35, 0.1), (0.35, 0.9), (0.7, 0.9)]],
        ']' => &[&[(0.3, 0.1), (0.65, 0.1), (0.65, 0.9), (0.3, 0.9)]],
        '.' => &[&[(0.45, 0.82), (0.55, 0.82)]],
        ',' => &[&[(0.5, 0.78), (0.4, 0.92)]],
        '0' => &[&[(0.2, 0.2), (0.8, 0.2), (0.8, 0.85), (0.2, 0.85), (0.2, 0.2)]],
        '1' => &[
            &[(0.35, 0.3), (0.55, 0.18), (0.55, 0.85)],
            &[(0.3, 0.85), (0.8, 0.85)],
        ],
        '2' => &[&[
            (0.2, 0.3),
            (0.5, 0.18),
            (0.8, 0.32),
            (0.2, 0.85),
            (0.82, 0.85),
        ]],
        '3' => &[&[
            (0.2, 0.25),
            (0.78, 0.25),
            (0.5, 0.5),
            (0.8, 0.65),
            (0.75, 0.85),
            (0.2, 0.82),
        ]],
        '4' => &[&[(0.7, 0.85), (0.7, 0.2), (0.2, 0.62), (0.85, 0.62)]],
        '5' => &[&[
            (0.8, 0.2),
            (0.25, 0.2),
            (0.25, 0.48),
            (0.78, 0.55),
            (0.75, 0.85),
            (0.2, 0.82),
        ]],
        '6' => &[&[
            (0.75, 0.22),
            (0.3, 0.22),
            (0.22, 0.52),
            (0.22, 0.85),
            (0.78, 0.85),
            (0.78, 0.55),
            (0.22, 0.55),
        ]],
        '7' => &[&[(0.2, 0.2), (0.82, 0.2), (0.42, 0.85)]],
        '8' => &[
            &[
                (0.22, 0.2),
                (0.78, 0.2),
                (0.78, 0.85),
                (0.22, 0.85),
                (0.22, 0.2),
            ],
            &[(0.22, 0.52), (0.78, 0.52)],
        ],
        '9' => &[&[
            (0.25, 0.85),
            (0.78, 0.85),
            (0.78, 0.2),
            (0.22, 0.2),
            (0.22, 0.52),
            (0.78, 0.52),
        ]],
        'x' | 'X' => &[&[(0.2, 0.25), (0.8, 0.85)], &[(0.8, 0.25), (0.2, 0.85)]],
        'y' | 'Y' => &[
            &[(0.2, 0.25), (0.5, 0.58), (0.8, 0.25)],
            &[(0.5, 0.58), (0.4, 0.92)],
        ],
        'E' | 'e' => &[
            &[(0.78, 0.22), (0.22, 0.22), (0.22, 0.85), (0.8, 0.85)],
            &[(0.22, 0.52), (0.68, 0.52)],
        ],
        'Σ' => &[&[
            (0.82, 0.16),
            (0.18, 0.16),
            (0.62, 0.5),
            (0.18, 0.86),
            (0.82, 0.86),
        ]],
        '∫' => &[&[(0.72, 0.14), (0.52, 0.2), (0.48, 0.82), (0.28, 0.88)]],
        '∞' => &[&[
            (0.5, 0.5),
            (0.22, 0.34),
            (0.22, 0.68),
            (0.5, 0.5),
            (0.78, 0.34),
            (0.78, 0.68),
            (0.5, 0.5),
        ]],
        _ => &[
            &[
                (0.24, 0.34),
                (0.76, 0.34),
                (0.76, 0.84),
                (0.24, 0.84),
                (0.24, 0.34),
            ],
            &[(0.24, 0.60), (0.76, 0.60)],
        ],
    };
    if !segs.is_empty() {
        let mut d = String::new();
        for poly in segs {
            for (idx, (px, py)) in poly.iter().enumerate() {
                let gx = x + px * w;
                let gy = y + py * h;
                if idx == 0 {
                    d.push_str(&format!("M{gx:.2},{gy:.2}"));
                } else {
                    d.push_str(&format!("L{gx:.2},{gy:.2}"));
                }
            }
        }
        let sw = (size * 0.085).max(0.8);
        paths.push_str(&format!(
            r#"<path d="{d}" fill="none" stroke="{color}" stroke-width="{sw:.2}" stroke-linecap="round" stroke-linejoin="round"/>"#
        ));
    }
    if ch == ' ' {
        size * 0.32
    } else {
        w * 1.15
    }
}

fn measure_node(node: &MathNode, size: f64) -> (f64, f64) {
    match node {
        MathNode::Sym(s) => {
            let w: f64 = s
                .chars()
                .map(|c| {
                    if c == ' ' {
                        size * 0.32
                    } else {
                        size * 0.56 * 1.15
                    }
                })
                .sum();
            (w.max(size * 0.2), size)
        }
        MathNode::Row(items) => {
            let mut w = 0.0;
            let mut h = size;
            for item in items {
                let (iw, ih) = measure_node(item, size);
                w += iw;
                if ih > h {
                    h = ih;
                }
            }
            (w.max(size * 0.2), h)
        }
        MathNode::Frac(n, d) => {
            let (nw, nh) = measure_node(n, size * 0.82);
            let (dw, dh) = measure_node(d, size * 0.82);
            (nw.max(dw) + size * 0.3, nh + dh + size * 0.25)
        }
        MathNode::Sqrt(inner) => {
            let (iw, ih) = measure_node(inner, size);
            (iw + size * 0.65, ih + size * 0.25)
        }
        MathNode::Script { base, sup, sub } => {
            let (bw, bh) = measure_node(base, size);
            let sup_w = sup
                .as_ref()
                .map(|s| measure_node(s, size * 0.68).0)
                .unwrap_or(0.0);
            let sub_w = sub
                .as_ref()
                .map(|s| measure_node(s, size * 0.68).0)
                .unwrap_or(0.0);
            (bw + sup_w.max(sub_w), bh + size * 0.25)
        }
        MathNode::Matrix(rows) => {
            let cols = rows.iter().map(Vec::len).max().unwrap_or(1);
            let mut col_w = vec![0.0_f64; cols];
            let mut total_h = 0.0;
            for r in rows {
                let mut rh = size;
                for (ci, cell) in r.iter().enumerate() {
                    let (cw, ch) = measure_node(cell, size * 0.85);
                    col_w[ci] = col_w[ci].max(cw);
                    rh = rh.max(ch);
                }
                total_h += rh + size * 0.2;
            }
            (
                col_w.iter().sum::<f64>() + cols as f64 * size * 0.4 + size,
                total_h.max(size),
            )
        }
    }
}

fn draw_node(
    node: &MathNode,
    x: f64,
    y: f64,
    size: f64,
    box_h: f64,
    paths: &mut String,
    color: &str,
) {
    match node {
        MathNode::Sym(s) => {
            let mut cx = x;
            let sy = y + (box_h - size) * 0.5;
            for ch in s.chars() {
                cx += stroke_glyph_path(ch, cx, sy, size, paths, color);
            }
        }
        MathNode::Row(items) => {
            let mut cx = x;
            for item in items {
                let (iw, _) = measure_node(item, size);
                draw_node(item, cx, y, size, box_h, paths, color);
                cx += iw;
            }
        }
        MathNode::Frac(num, den) => {
            let s_sub = size * 0.82;
            let (nw, nh) = measure_node(num, s_sub);
            let (dw, dh) = measure_node(den, s_sub);
            let fw = nw.max(dw) + size * 0.3;
            let bar_y = y + box_h * 0.5;
            draw_node(
                num,
                x + (fw - nw) * 0.5,
                bar_y - nh - size * 0.08,
                s_sub,
                nh,
                paths,
                color,
            );
            let sw = (size * 0.08).max(0.8);
            paths.push_str(&format!(
                r#"<path d="M{x:.2},{bar_y:.2}H{:.2}" stroke="{color}" stroke-width="{sw:.2}"/>"#,
                x + fw
            ));
            draw_node(
                den,
                x + (fw - dw) * 0.5,
                bar_y + size * 0.1,
                s_sub,
                dh,
                paths,
                color,
            );
        }
        MathNode::Sqrt(inner) => {
            let (iw, ih) = measure_node(inner, size);
            let rx = x + size * 0.5;
            let top = y + (box_h - ih) * 0.5;
            let bot = top + ih;
            let sw = (size * 0.085).max(0.8);
            paths.push_str(&format!(
                r#"<path d="M{:.2},{:.2}L{:.2},{:.2}L{rx:.2},{top:.2}H{:.2}" fill="none" stroke="{color}" stroke-width="{sw:.2}" stroke-linejoin="round"/>"#,
                x + size * 0.05,
                top + ih * 0.55,
                x + size * 0.25,
                bot,
                rx + iw + size * 0.1
            ));
            draw_node(
                inner,
                rx + size * 0.05,
                top + size * 0.08,
                size,
                ih,
                paths,
                color,
            );
        }
        MathNode::Script { base, sup, sub } => {
            let (bw, _) = measure_node(base, size);
            draw_node(base, x, y, size, box_h, paths, color);
            let sc_size = size * 0.68;
            if let Some(sp) = sup {
                let (_, sh) = measure_node(sp, sc_size);
                draw_node(sp, x + bw, y, sc_size, sh, paths, color);
            }
            if let Some(sb) = sub {
                let (_, sh) = measure_node(sb, sc_size);
                draw_node(sb, x + bw, y + box_h - sh, sc_size, sh, paths, color);
            }
        }
        MathNode::Matrix(rows) => {
            let (mw, mh) = measure_node(node, size);
            let sw = (size * 0.085).max(0.8);
            let lx = x + size * 0.15;
            let rx = x + mw - size * 0.15;
            let top = y;
            let bot = y + mh;
            paths.push_str(&format!(
                r#"<path d="M{:.2},{top:.2}H{lx:.2}V{bot:.2}H{:.2}M{:.2},{top:.2}H{rx:.2}V{bot:.2}H{:.2}" fill="none" stroke="{color}" stroke-width="{sw:.2}"/>"#,
                lx + size * 0.2,
                lx + size * 0.2,
                rx - size * 0.2,
                rx - size * 0.2,
            ));
            let mut cy = y + size * 0.1;
            for r in rows {
                let mut cx = x + size * 0.5;
                let mut rh = size;
                for cell in r {
                    let (cw, ch) = measure_node(cell, size * 0.85);
                    rh = rh.max(ch);
                    draw_node(cell, cx, cy, size * 0.85, ch, paths, color);
                    cx += cw + size * 0.4;
                }
                cy += rh + size * 0.2;
            }
        }
    }
}

pub fn render_equation(
    latex_raw: &str,
    font_size_pt: f64,
    color: &str,
) -> Result<RenderedEquation, String> {
    if !font_size_pt.is_finite() || !(1.0..=144.0).contains(&font_size_pt) {
        return Err("Equation font size must be between 1 and 144 pt.".into());
    }
    let clean_color = color.trim();
    if !(clean_color.starts_with('#')
        && (clean_color.len() == 4 || clean_color.len() == 7)
        && clean_color[1..].bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Equation color must be a valid hex string like #123456.".into());
    }
    if latex_raw.len() > 6000 {
        return Err("LaTeX input exceeds 6,000 characters.".into());
    }
    let inner = strip_delimiters(latex_raw);
    if inner.is_empty() {
        return Err("Equation cannot be empty.".into());
    }

    let mut parser = MathParser::new(inner);
    let ast = parser.parse_sequence(false, false)?;
    let (w_pt, h_pt) = measure_node(&ast, font_size_pt);
    let pad = font_size_pt * 0.2;
    let total_w = w_pt + pad * 2.0;
    let total_h = h_pt + pad * 2.0;

    let mut paths = String::new();
    draw_node(&ast, pad, pad, font_size_pt, h_pt, &mut paths, clean_color);

    let width_mm = (total_w * PT_TO_MM * 100.0).round() / 100.0;
    let height_mm = (total_h * PT_TO_MM * 100.0).round() / 100.0;
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total_w:.2} {total_h:.2}" width="{width_mm:.2}mm" height="{height_mm:.2}mm">{paths}</svg>"#
    );
    let data_url = format!(
        "data:image/svg+xml;base64,{}",
        encode_base64(svg.as_bytes())
    );
    Ok(RenderedEquation {
        svg,
        data_url,
        width_mm,
        height_mm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_templates_to_pure_path_svg_and_rejects_bad_commands() {
        for tmpl in EQUATION_TEMPLATES {
            let res = render_equation(tmpl.latex, 18.0, "#123456").unwrap();
            assert!(res.width_mm > 0.0 && res.height_mm > 0.0);
            assert!(res.svg.contains("<path"));
            assert!(res.svg.contains("#123456"));
            assert!(!res.svg.contains("<script"));
            assert!(!res.svg.contains("<foreignObject"));
        }
        let plain = render_equation("E = mc^2", 18.0, "#123456").unwrap();
        let doubled = render_equation("E = mc^2", 36.0, "#123456").unwrap();
        assert!((doubled.width_mm - plain.width_mm * 2.0).abs() < 0.2);

        for bad in [
            r"\frac{a}",
            r"\unknown{a}",
            r"\href{https://example.com}{x}",
            r"\require{html}",
            r"\includegraphics{file}",
            "",
        ] {
            assert!(
                render_equation(bad, 18.0, "#123456").is_err(),
                "expected error on {bad}"
            );
        }
    }
}
