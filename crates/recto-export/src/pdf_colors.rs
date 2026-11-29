use std::collections::{BTreeMap, HashMap};

use recto_core::model::types::{FillGradient, ProjectState};
use recto_layout::color::{
    color_to_cmyk, convert_rgb_to_cmyk_icc, explicit_cmyk, get_freetone_color, inspect_icc_header,
    rgb_color, safe_spot_name, Cmyk, FreeToneSpotColor,
};

use crate::pdf_writer::PdfObjectStore;

#[derive(Debug, Clone)]
pub struct GradientShadingRecord {
    pub page_index: usize,
    pub name: String,
    pub shading_type: u8, // 2 linear, 3 radial
    pub coords: Vec<f64>,
    pub stops: Vec<(f64, [f64; 4])>,
}

pub struct PdfColorContext {
    pub managed_palette: HashMap<String, Cmyk>,
    pub icc_profile_bytes: Option<Vec<u8>>,
    pub icc_description: String,
    pub spots: BTreeMap<String, &'static FreeToneSpotColor>,
    pub ext_gstates: BTreeMap<String, String>,
    pub shadings: Vec<GradientShadingRecord>,
}

impl PdfColorContext {
    pub fn from_state(state: &ProjectState, overprint_black: bool) -> Result<Self, String> {
        let mut ext_gstates = BTreeMap::new();
        ext_gstates.insert(
            "GSOverprint".to_string(),
            "<< /Type /ExtGState /OP true /op true /OPM 1 >>".to_string(),
        );
        ext_gstates.insert(
            "GSKnockout".to_string(),
            "<< /Type /ExtGState /OP false /op false /OPM 0 >>".to_string(),
        );
        let _ = overprint_black;

        let mut managed_palette = HashMap::new();
        let mut icc_profile_bytes = None;
        let mut icc_description = String::new();

        if let Some(cm) = state
            .settings
            .color_management
            .as_ref()
            .filter(|c| c.convert_pdf)
        {
            let prof_raw = recto_layout::fonts::decode_base64(&cm.output_profile.data)?;
            let header = inspect_icc_header(&prof_raw)?;
            if header.profile_class != "prtr" || header.color_space != "CMYK" {
                return Err(
                    "Choose a CMYK printer output profile, rather than a display or DeviceLink profile."
                        .into(),
                );
            }
            icc_description = cm
                .output_profile
                .description
                .chars()
                .map(|c| {
                    if c.is_ascii() && !c.is_control() {
                        c
                    } else {
                        '?'
                    }
                })
                .collect();

            let mut names = vec![
                "#000000".to_string(),
                "#ffffff".to_string(),
                "#222222".to_string(),
                "#333333".to_string(),
                "#555555".to_string(),
                "#e8e8e8".to_string(),
                "#f9f9f9".to_string(),
                "black".to_string(),
                "white".to_string(),
            ];
            let json = serde_json::to_value(state).unwrap_or_default();
            collect_colors_recursive(&json, &mut names);
            names.sort();
            names.dedup();
            if names.len() > 4096 {
                return Err("ICC export supports up to 4,096 distinct vector colours.".into());
            }

            let mut pixels = Vec::with_capacity(names.len() * 3);
            for name in &names {
                let rgb = rgb_color(name).ok_or_else(|| {
                    format!(
                        "ICC export cannot interpret colour “{name}”. Use a hex, RGB or CMYK colour, or flatten the artwork."
                    )
                })?;
                pixels.extend_from_slice(&rgb);
            }
            let cmyk_bytes =
                convert_rgb_to_cmyk_icc(&prof_raw, &pixels, &cm.intent, cm.preserve_pure_black)?;
            for (i, name) in names.into_iter().enumerate() {
                let off = i * 4;
                managed_palette.insert(
                    name,
                    [
                        f64::from(cmyk_bytes[off]) / 255.0 * 100.0,
                        f64::from(cmyk_bytes[off + 1]) / 255.0 * 100.0,
                        f64::from(cmyk_bytes[off + 2]) / 255.0 * 100.0,
                        f64::from(cmyk_bytes[off + 3]) / 255.0 * 100.0,
                    ],
                );
            }
            icc_profile_bytes = Some(prof_raw);
        }

        Ok(Self {
            managed_palette,
            icc_profile_bytes,
            icc_description,
            spots: BTreeMap::new(),
            ext_gstates,
            shadings: Vec::new(),
        })
    }

    pub fn resolve_cmyk(&self, color_str: Option<&str>) -> [f64; 4] {
        let Some(raw) = color_str else {
            return [0.0, 0.0, 0.0, 1.0];
        };
        let key = raw.trim().to_ascii_lowercase();
        let pct = self
            .managed_palette
            .get(&key)
            .copied()
            .unwrap_or_else(|| color_to_cmyk(Some(raw)));
        [
            pct[0] / 100.0,
            pct[1] / 100.0,
            pct[2] / 100.0,
            pct[3] / 100.0,
        ]
    }

    pub fn register_spot(&mut self, query: &str) -> Option<String> {
        let spot = get_freetone_color(query)?;
        let safe = safe_spot_name(spot.name);
        self.spots.insert(safe.clone(), spot);
        Some(safe)
    }

    pub fn register_alpha_blend(
        &mut self,
        opacity: f64,
        blend_mode: Option<&str>,
    ) -> Option<String> {
        let op = opacity.clamp(0.0, 1.0);
        let bm = blend_mode.unwrap_or("normal");
        let pdf_bm = match bm {
            "multiply" => "Multiply",
            "screen" => "Screen",
            "overlay" => "Overlay",
            _ => "Normal",
        };
        if (op - 1.0).abs() < 1e-4 && pdf_bm == "Normal" {
            return None;
        }
        let op_key = (op * 1000.0).round() as u32;
        let name = format!("GS_{op_key}_{pdf_bm}");
        if !self.ext_gstates.contains_key(&name) {
            let dict = format!(
                "<< /Type /ExtGState /ca {:.4} /CA {:.4} /BM /{pdf_bm} >>",
                op, op
            );
            self.ext_gstates.insert(name.clone(), dict);
        }
        Some(name)
    }

    pub fn register_gradient(
        &mut self,
        page_index: usize,
        gradient: &FillGradient,
        box_pt: [f64; 4], // [x_pt, y_bottom_pt, w_pt, h_pt] where start/end use SVG top-down normalized 0..1
    ) -> Option<String> {
        if gradient.stops.is_empty() {
            return None;
        }
        let name = format!("RectoShading{}", self.shadings.len() + 1);
        let [bx, by, bw, bh] = box_pt;
        let x1 = bx + gradient.start.x * bw;
        let y1 = by + (1.0 - gradient.start.y) * bh;
        let x2 = bx + gradient.end.x * bw;
        let y2 = by + (1.0 - gradient.end.y) * bh;
        let radius = (x2 - x1).hypot(y2 - y1).max(0.001);

        let mut stops: Vec<(f64, [f64; 4])> = gradient
            .stops
            .iter()
            .map(|s| (s.offset.clamp(0.0, 1.0), self.resolve_cmyk(Some(&s.color))))
            .collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        if stops[0].0 > 0.0 {
            stops.insert(0, (0.0, stops[0].1));
        }
        if stops.last().unwrap().0 < 1.0 {
            stops.push((1.0, stops.last().unwrap().1));
        }
        if stops.len() < 2 {
            stops.push((1.0, stops[0].1));
        }

        let radial = gradient.kind == "radial";
        let mut coords = if radial {
            vec![x1, y1, 0.0, x1, y1, radius]
        } else {
            vec![x1, y1, x2, y2]
        };
        if !radial && (coords[0] - coords[2]).abs() < 1e-6 && (coords[1] - coords[3]).abs() < 1e-6 {
            coords[2] += 0.001;
        }
        self.shadings.push(GradientShadingRecord {
            page_index,
            name: name.clone(),
            shading_type: if radial { 3 } else { 2 },
            coords,
            stops,
        });
        Some(name)
    }

    pub fn write_page_color_resources(
        &self,
        store: &mut PdfObjectStore,
        page_index: usize,
        allow_live_transparency: bool,
    ) -> (String, String, String) {
        let mut gs_entries = Vec::new();
        for (name, dict) in &self.ext_gstates {
            if !allow_live_transparency
                && (dict.contains("/ca ") || dict.contains("/CA ") || dict.contains("/BM "))
            {
                continue;
            }
            let id = store.push(dict.as_bytes().to_vec());
            gs_entries.push(format!("/{name} {id} 0 R"));
        }
        let gs_res = if gs_entries.is_empty() {
            String::new()
        } else {
            format!("/ExtGState << {} >>", gs_entries.join(" "))
        };

        let mut cs_entries = Vec::new();
        for (safe, spot) in &self.spots {
            let fn_dict = format!(
                "<< /FunctionType 2 /Domain [0 1] /Range [0 1 0 1 0 1 0 1] /C0 [0 0 0 0] /C1 [{:.4} {:.4} {:.4} {:.4}] /N 1 >>",
                spot.cmyk[0], spot.cmyk[1], spot.cmyk[2], spot.cmyk[3]
            );
            let fn_id = store.push(fn_dict.into_bytes());
            cs_entries.push(format!(
                "/CS_{safe} [/Separation /{safe} /DeviceCMYK {fn_id} 0 R]"
            ));
        }
        let cs_res = if cs_entries.is_empty() {
            String::new()
        } else {
            format!("/ColorSpace << {} >>", cs_entries.join(" "))
        };

        let mut sh_entries = Vec::new();
        for sh in &self.shadings {
            if sh.page_index != page_index {
                continue;
            }
            let mut fn_ids = Vec::new();
            for win in sh.stops.windows(2) {
                let c0 = win[0].1;
                let c1 = win[1].1;
                let fdict = format!(
                    "<< /FunctionType 2 /Domain [0 1] /C0 [{:.4} {:.4} {:.4} {:.4}] /C1 [{:.4} {:.4} {:.4} {:.4}] /N 1 >>",
                    c0[0], c0[1], c0[2], c0[3], c1[0], c1[1], c1[2], c1[3]
                );
                fn_ids.push(store.push(fdict.into_bytes()));
            }
            let fn_ref = if fn_ids.len() == 1 {
                fn_ids[0]
            } else {
                let refs: Vec<String> = fn_ids.iter().map(|id| format!("{id} 0 R")).collect();
                let bounds: Vec<String> = sh.stops[1..sh.stops.len() - 1]
                    .iter()
                    .map(|(off, _)| format!("{off:.4}"))
                    .collect();
                let enc: Vec<&str> = fn_ids.iter().flat_map(|_| ["0", "1"]).collect();
                let stitch = format!(
                    "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{}] /Encode [{}] >>",
                    refs.join(" "),
                    bounds.join(" "),
                    enc.join(" ")
                );
                store.push(stitch.into_bytes())
            };
            let coords_str: Vec<String> = sh.coords.iter().map(|v| format!("{v:.4}")).collect();
            let sh_dict = format!(
                "<< /ShadingType {} /ColorSpace /DeviceCMYK /Coords [{}] /Function {fn_ref} 0 R /Extend [true true] >>",
                sh.shading_type,
                coords_str.join(" ")
            );
            let sh_id = store.push(sh_dict.into_bytes());
            sh_entries.push(format!("/{} {sh_id} 0 R", sh.name));
        }
        let sh_res = if sh_entries.is_empty() {
            String::new()
        } else {
            format!("/Shading << {} >>", sh_entries.join(" "))
        };

        (gs_res, cs_res, sh_res)
    }
}

fn collect_colors_recursive(val: &serde_json::Value, out: &mut Vec<String>) {
    const COLOR_KEYS: &[&str] = &[
        "color",
        "fillColor",
        "strokeColor",
        "backgroundColor",
        "borderColor",
        "textColor",
        "headerFillColor",
        "headerTextColor",
        "footerFillColor",
        "footerTextColor",
        "alternateRowColor",
    ];
    match val {
        serde_json::Value::Array(arr) => {
            for v in arr {
                collect_colors_recursive(v, out);
            }
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if COLOR_KEYS.contains(&k.as_str()) {
                    if let Some(s) = v.as_str() {
                        let clean = s.trim().to_ascii_lowercase();
                        if !clean.is_empty()
                            && clean != "transparent"
                            && clean != "none"
                            && explicit_cmyk(&clean).is_none()
                        {
                            out.push(clean);
                        }
                    }
                } else {
                    collect_colors_recursive(v, out);
                }
            }
        }
        _ => {}
    }
}
