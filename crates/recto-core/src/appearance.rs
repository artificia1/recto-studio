use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Midnight,
    Oled,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    #[default]
    Blue,
    Jade,
    Violet,
    Amber,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ButtonStyle {
    #[default]
    Classic,
    Minimal,
    Glass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PasteboardTone {
    #[default]
    Charcoal,
    Gray,
    Light,
}

impl PasteboardTone {
    pub fn hex(self) -> &'static str {
        match self {
            Self::Charcoal => "#1e1e1e",
            Self::Gray => "#666970",
            Self::Light => "#dce1e8",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    pub theme: Theme,
    pub accent: Accent,
    pub compact: bool,
    pub pasteboard: PasteboardTone,
    pub button_style: ButtonStyle,
    pub custom_accent: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            accent: Accent::Blue,
            compact: false,
            pasteboard: PasteboardTone::Charcoal,
            button_style: ButtonStyle::Classic,
            custom_accent: "#0d99ff".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialAppearance {
    pub theme: Option<serde_json::Value>,
    pub accent: Option<serde_json::Value>,
    pub compact: Option<serde_json::Value>,
    pub pasteboard: Option<serde_json::Value>,
    pub button_style: Option<serde_json::Value>,
    pub custom_accent: Option<serde_json::Value>,
}

fn is_valid_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn normalize_appearance(saved: &PartialAppearance) -> Appearance {
    let def = Appearance::default();
    let theme = saved
        .theme
        .as_ref()
        .and_then(|v| serde_json::from_value::<Theme>(v.clone()).ok())
        .unwrap_or(def.theme);
    let accent = saved
        .accent
        .as_ref()
        .and_then(|v| serde_json::from_value::<Accent>(v.clone()).ok())
        .unwrap_or(def.accent);
    let compact = saved
        .compact
        .as_ref()
        .and_then(|v| v.as_bool())
        .unwrap_or(def.compact);
    let pasteboard = saved
        .pasteboard
        .as_ref()
        .and_then(|v| serde_json::from_value::<PasteboardTone>(v.clone()).ok())
        .unwrap_or(def.pasteboard);
    let button_style = saved
        .button_style
        .as_ref()
        .and_then(|v| serde_json::from_value::<ButtonStyle>(v.clone()).ok())
        .unwrap_or(def.button_style);
    let custom_accent = saved
        .custom_accent
        .as_ref()
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_hex_color(s))
        .map(str::to_string)
        .unwrap_or(def.custom_accent);

    Appearance {
        theme,
        accent,
        compact,
        pasteboard,
        button_style,
        custom_accent,
    }
}

#[derive(Debug, Serialize)]
struct AppearanceEnvelope<'a> {
    format: &'a str,
    version: u32,
    appearance: &'a Appearance,
}

pub fn serialize_appearance(value: &Appearance) -> Result<String, String> {
    let env = AppearanceEnvelope {
        format: "recto-appearance",
        version: 1,
        appearance: value,
    };
    serde_json::to_string_pretty(&env).map_err(|e| e.to_string())
}

pub fn parse_appearance(text: &str) -> Result<Appearance, String> {
    if text.len() > 8192 {
        return Err("Choose an appearance profile smaller than 8 KiB.".to_string());
    }
    let raw: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("Invalid appearance JSON: {e}"))?;
    let format = raw.get("format").and_then(|v| v.as_str());
    let version = raw.get("version").and_then(|v| v.as_u64());
    let app_obj = raw.get("appearance").and_then(|v| v.as_object());
    if format != Some("recto-appearance") || version != Some(1) {
        return Err("Choose a Recto appearance profile.".to_string());
    }
    let Some(app_obj) = app_obj else {
        return Err("Choose a Recto appearance profile.".to_string());
    };
    let partial: PartialAppearance =
        serde_json::from_value(serde_json::Value::Object(app_obj.clone())).map_err(|_| {
            "The profile has missing or unsupported appearance settings.".to_string()
        })?;
    let normalized = normalize_appearance(&partial);
    let normalized_val = serde_json::to_value(&normalized).map_err(|e| e.to_string())?;
    let norm_obj = normalized_val
        .as_object()
        .ok_or_else(|| "Internal serialization error".to_string())?;
    for (k, v) in norm_obj {
        if app_obj.get(k) != Some(v) {
            return Err("The profile has missing or unsupported appearance settings.".to_string());
        }
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_and_validates_appearance() {
        let app = Appearance {
            theme: Theme::Midnight,
            accent: Accent::Custom,
            compact: true,
            pasteboard: PasteboardTone::Gray,
            button_style: ButtonStyle::Glass,
            custom_accent: "#ff3366".into(),
        };
        let encoded = serialize_appearance(&app).unwrap();
        let decoded = parse_appearance(&encoded).unwrap();
        assert_eq!(decoded, app);

        assert!(parse_appearance("{}").is_err());
        assert!(parse_appearance(&"x".repeat(9000)).is_err());
        let bad_hex = encoded.replace("#ff3366", "not-hex");
        assert!(parse_appearance(&bad_hex).is_err());
    }
}
