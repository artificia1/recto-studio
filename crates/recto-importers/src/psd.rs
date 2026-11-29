use psd::Psd;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PsdLayerInfo {
    pub id: u32,
    pub name: String,
    pub visible: bool,
    pub opacity: u8,
    pub blend_mode: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PsdDocumentSummary {
    pub width: u32,
    pub height: u32,
    pub channels: u16,
    pub depth: u16,
    pub color_mode: String,
    pub has_icc_profile: bool,
    pub icc_profile_bytes: Option<usize>,
    pub layers: Vec<PsdLayerInfo>,
    pub composite_rgba: Vec<u8>,
    pub sha256: String,
}

fn read_u16_be(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(off..off + 2)?.try_into().ok()?,
    ))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(off..off + 4)?.try_into().ok()?,
    ))
}

fn color_mode_name(code: u16) -> &'static str {
    match code {
        0 => "Bitmap",
        1 => "Grayscale",
        2 => "Indexed",
        3 => "RGB",
        4 => "CMYK",
        7 => "Multichannel",
        8 => "Duotone",
        9 => "Lab",
        _ => "Unknown",
    }
}

fn extract_icc_profile_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 34 || &bytes[0..4] != b"8BPS" {
        return None;
    }
    let color_mode_len = read_u32_be(bytes, 26)? as usize;
    let res_len_off = 30usize.checked_add(color_mode_len)?;
    let res_len = read_u32_be(bytes, res_len_off)? as usize;
    let mut pos = res_len_off + 4;
    let end = pos.checked_add(res_len)?.min(bytes.len());
    while pos + 12 <= end {
        if &bytes[pos..pos + 4] != b"8BIM" {
            break;
        }
        let res_id = read_u16_be(bytes, pos + 4)?;
        let name_len = *bytes.get(pos + 6)? as usize;
        let padded_name = (name_len + 1).div_ceil(2) * 2;
        let data_size_off = pos + 6 + padded_name;
        let data_size = read_u32_be(bytes, data_size_off)? as usize;
        let data_start = data_size_off + 4;
        if res_id == 0x040F {
            return Some(data_size);
        }
        let padded_data = data_size.div_ceil(2) * 2;
        pos = data_start.saturating_add(padded_data);
    }
    None
}

fn has_complete_psd_sections(bytes: &[u8]) -> bool {
    let Some(color_len) = read_u32_be(bytes, 26).map(|n| n as usize) else {
        return false;
    };
    let Some(res_off) = 30usize.checked_add(color_len) else {
        return false;
    };
    let Some(res_len) = read_u32_be(bytes, res_off).map(|n| n as usize) else {
        return false;
    };
    let Some(layer_off) = res_off.checked_add(4).and_then(|v| v.checked_add(res_len)) else {
        return false;
    };
    let Some(layer_len) = read_u32_be(bytes, layer_off).map(|n| n as usize) else {
        return false;
    };
    let Some(img_off) = layer_off
        .checked_add(4)
        .and_then(|v| v.checked_add(layer_len))
    else {
        return false;
    };
    bytes.len() >= img_off + 2
}

pub fn parse_psd_file(bytes: &[u8]) -> Result<PsdDocumentSummary, String> {
    if bytes.len() < 26 || &bytes[0..4] != b"8BPS" {
        return Err("Not a valid Adobe Photoshop (.psd) file.".into());
    }
    let channels = read_u16_be(bytes, 12).unwrap_or(0);
    let height = read_u32_be(bytes, 14).unwrap_or(0);
    let width = read_u32_be(bytes, 18).unwrap_or(0);
    let depth = read_u16_be(bytes, 22).unwrap_or(8);
    let color_mode_code = read_u16_be(bytes, 24).unwrap_or(3);
    let icc_len = extract_icc_profile_len(bytes);
    let sha256: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    if color_mode_code == 3 && depth == 8 && has_complete_psd_sections(bytes) {
        if let Ok(psd_doc) = Psd::from_bytes(bytes) {
            let layers = psd_doc
                .layers()
                .iter()
                .enumerate()
                .map(|(idx, l)| PsdLayerInfo {
                    id: (idx + 1) as u32,
                    name: l.name().to_string(),
                    visible: l.visible(),
                    opacity: l.opacity(),
                    blend_mode: format!("{:?}", l.blend_mode()),
                    left: l.layer_left(),
                    top: l.layer_top(),
                    right: l.layer_right(),
                    bottom: l.layer_bottom(),
                })
                .collect();
            let composite_rgba = psd_doc.rgba();
            return Ok(PsdDocumentSummary {
                width: psd_doc.width(),
                height: psd_doc.height(),
                channels,
                depth,
                color_mode: color_mode_name(color_mode_code).into(),
                has_icc_profile: icc_len.is_some(),
                icc_profile_bytes: icc_len,
                layers,
                composite_rgba,
                sha256,
            });
        }
    }

    Ok(PsdDocumentSummary {
        width,
        height,
        channels,
        depth,
        color_mode: color_mode_name(color_mode_code).into(),
        has_icc_profile: icc_len.is_some(),
        icc_profile_bytes: icc_len,
        layers: Vec::new(),
        composite_rgba: Vec::new(),
        sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_and_parses_cmyk_psd_headers() {
        assert!(parse_psd_file(b"not a psd").is_err());
        let mut header = vec![0u8; 34];
        header[0..4].copy_from_slice(b"8BPS");
        header[4..6].copy_from_slice(&1u16.to_be_bytes());
        header[12..14].copy_from_slice(&4u16.to_be_bytes());
        header[14..18].copy_from_slice(&120u32.to_be_bytes());
        header[18..22].copy_from_slice(&80u32.to_be_bytes());
        header[22..24].copy_from_slice(&8u16.to_be_bytes());
        header[24..26].copy_from_slice(&4u16.to_be_bytes());
        let parsed = parse_psd_file(&header).unwrap();
        assert_eq!(parsed.width, 80);
        assert_eq!(parsed.height, 120);
        assert_eq!(parsed.color_mode, "CMYK");
    }
}
