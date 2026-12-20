use std::collections::BTreeSet;
use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily, FontId};
use recto_core::model::types::FontAsset;
use recto_layout::fonts::{decode_base64, unpack_woff1_to_sfnt, FontManager};

#[derive(Clone, Default)]
pub struct SystemFontBlobs {
    pub ui_regular: Option<Arc<Vec<u8>>>,
    pub ui_bold: Option<Arc<Vec<u8>>>,
    pub serif_regular: Option<Arc<Vec<u8>>>,
    pub serif_bold: Option<Arc<Vec<u8>>>,
    pub serif_italic: Option<Arc<Vec<u8>>>,
    pub times_regular: Option<Arc<Vec<u8>>>,
    pub sans_regular: Option<Arc<Vec<u8>>>,
    pub sans_bold: Option<Arc<Vec<u8>>>,
    pub mono_regular: Option<Arc<Vec<u8>>>,
}

pub fn load_system_fonts(fonts: &FontManager) -> SystemFontBlobs {
    fonts.load_system_fonts();
    let pick = |names: &[&str]| -> Option<Arc<Vec<u8>>> {
        names
            .iter()
            .find_map(|name| fonts.get_font(name).map(|f| Arc::clone(&f.sfnt_bytes)))
    };

    let mut blobs = SystemFontBlobs {
        ui_regular: pick(&["segoe ui", "inter", "arial", "sans-serif"]),
        ui_bold: pick(&["segoe ui bold", "inter bold", "arial bold"]),
        serif_regular: pick(&["georgia", "serif", "times new roman", "times"]),
        serif_bold: pick(&["georgia bold", "serif bold"]),
        serif_italic: pick(&["georgia italic", "serif italic"]),
        times_regular: pick(&["times", "times new roman", "georgia"]),
        sans_regular: pick(&["arial", "segoe ui", "sans-serif"]),
        sans_bold: pick(&["arial bold", "segoe ui bold"]),
        mono_regular: pick(&["consolas", "courier new", "monospace"]),
    };
    if blobs.ui_regular.is_none() {
        blobs.ui_regular = blobs.sans_regular.clone();
    }
    if blobs.sans_regular.is_none() {
        blobs.sans_regular = blobs.ui_regular.clone();
    }
    blobs
}

fn insert_blob(defs: &mut FontDefinitions, key: &str, blob: &Arc<Vec<u8>>) {
    let data = FontData::from_blob(Arc::clone(blob) as Arc<dyn AsRef<[u8]> + Send + Sync>, 0);
    defs.font_data.insert(key.to_string(), Arc::new(data));
}

fn register_family(defs: &mut FontDefinitions, family: FontFamily, keys: &[&str]) {
    let list = defs.families.entry(family).or_default();
    for k in keys.iter().rev() {
        if defs.font_data.contains_key(*k) && !list.iter().any(|x| x == k) {
            list.insert(0, (*k).to_string());
        }
    }
}

pub fn build_egui_font_definitions(
    system: &SystemFontBlobs,
    embedded: &[FontAsset],
    fonts_mgr: &FontManager,
) -> FontDefinitions {
    let mut defs = FontDefinitions::default();

    if let Some(ref b) = system.ui_regular {
        insert_blob(&mut defs, "recto_ui", b);
    }
    if let Some(ref b) = system.ui_bold {
        insert_blob(&mut defs, "recto_ui_bold", b);
    }
    if let Some(ref b) = system.sans_regular {
        insert_blob(&mut defs, "recto_sans", b);
    }
    if let Some(ref b) = system.sans_bold {
        insert_blob(&mut defs, "recto_sans_bold", b);
    }
    if let Some(ref b) = system.serif_regular {
        insert_blob(&mut defs, "recto_serif", b);
    }
    if let Some(ref b) = system.serif_bold {
        insert_blob(&mut defs, "recto_serif_bold", b);
    }
    if let Some(ref b) = system.serif_italic {
        insert_blob(&mut defs, "recto_serif_italic", b);
    }
    if let Some(ref b) = system.times_regular {
        insert_blob(&mut defs, "recto_times", b);
    }
    if let Some(ref b) = system.mono_regular {
        insert_blob(&mut defs, "recto_mono", b);
    }

    register_family(
        &mut defs,
        FontFamily::Proportional,
        &["recto_ui", "recto_sans"],
    );
    register_family(&mut defs, FontFamily::Monospace, &["recto_mono"]);
    register_family(
        &mut defs,
        FontFamily::Name("serif".into()),
        &["recto_serif", "recto_times", "recto_ui"],
    );
    register_family(
        &mut defs,
        FontFamily::Name("serif_bold".into()),
        &["recto_serif_bold", "recto_serif", "recto_ui_bold"],
    );
    register_family(
        &mut defs,
        FontFamily::Name("serif_italic".into()),
        &["recto_serif_italic", "recto_serif"],
    );
    register_family(
        &mut defs,
        FontFamily::Name("times".into()),
        &["recto_times", "recto_serif"],
    );
    register_family(
        &mut defs,
        FontFamily::Name("sans".into()),
        &["recto_sans", "recto_ui"],
    );
    register_family(
        &mut defs,
        FontFamily::Name("sans_bold".into()),
        &["recto_sans_bold", "recto_ui_bold", "recto_sans"],
    );
    register_family(&mut defs, FontFamily::Name("mono".into()), &["recto_mono"]);

    let mut seen = BTreeSet::new();
    for asset in embedded {
        let fam_key = asset.family.trim().to_ascii_lowercase();
        if fam_key.is_empty() || !seen.insert(fam_key.clone()) {
            continue;
        }
        let sfnt = if let Some(loaded) = fonts_mgr.get_font(&asset.family) {
            Some(Arc::clone(&loaded.sfnt_bytes))
        } else {
            let b64 = asset
                .data
                .split_once("base64,")
                .map_or(asset.data.as_ref(), |(_, b)| b);
            decode_base64(b64).ok().and_then(|raw| {
                let unpacked = if raw.starts_with(b"wOFF") {
                    unpack_woff1_to_sfnt(&raw).ok()?
                } else {
                    raw
                };
                Some(Arc::new(unpacked))
            })
        };
        if let Some(blob) = sfnt {
            let data_key = format!("emb_{fam_key}");
            insert_blob(&mut defs, &data_key, &blob);
            defs.families.insert(
                FontFamily::Name(fam_key.into()),
                vec![data_key, "recto_serif".to_string(), "recto_ui".to_string()],
            );
        }
    }

    // A system font scan can return no usable fonts on a minimal installation.
    // Keep the bundled proportional and symbol fonts available for every family.
    let fallback = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (family, names) in &mut defs.families {
        names.retain(|name| defs.font_data.contains_key(name));
        if matches!(family, FontFamily::Name(_)) {
            for name in &fallback {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
    }

    defs
}

#[cfg(test)]
thread_local! {
    pub(crate) static FACE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn egui_font_id_for_style(
    family_spec: &str,
    bold: bool,
    italic: bool,
    px_size: f32,
    defs: &FontDefinitions,
) -> FontId {
    #[cfg(test)]
    FACE_LOOKUPS.set(FACE_LOOKUPS.get() + 1);
    let lower = family_spec.trim().to_ascii_lowercase();
    for part in lower.split(',') {
        let clean = part.trim().trim_matches(['"', '\'']);
        if clean.is_empty() {
            continue;
        }
        let emb_name = FontFamily::Name(clean.into());
        // Only a document face overrides the style resolution below.
        // Generic names like "serif" also exist in defs.families.
        if defs.font_data.contains_key(&format!("emb_{clean}")) {
            return FontId::new(px_size.max(2.0), emb_name);
        }
    }

    let family = if lower.contains("mono") || lower.contains("courier") || lower.contains("consola")
    {
        FontFamily::Name("mono".into())
    } else if lower.contains("sans")
        || lower.contains("inter")
        || lower.contains("arial")
        || lower.contains("helvetica")
        || lower.contains("segoe")
    {
        if bold {
            FontFamily::Name("sans_bold".into())
        } else {
            FontFamily::Name("sans".into())
        }
    } else if bold {
        FontFamily::Name("serif_bold".into())
    } else if italic {
        FontFamily::Name("serif_italic".into())
    } else if lower.contains("times") {
        FontFamily::Name("times".into())
    } else {
        FontFamily::Name("serif".into())
    };
    FontId::new(px_size.max(2.0), family)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_fallback_does_not_swallow_bold_or_italic() {
        let defs =
            build_egui_font_definitions(&SystemFontBlobs::default(), &[], &FontManager::new());
        for (family, bold, italic, name) in [
            ("Georgia, serif", true, false, "serif_bold"),
            ("serif", false, true, "serif_italic"),
            ("Inter, sans-serif", true, false, "sans_bold"),
        ] {
            assert_eq!(
                egui_font_id_for_style(family, bold, italic, 12., &defs).family,
                FontFamily::Name(name.into())
            );
        }
    }
}
