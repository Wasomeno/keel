//! Viewer settings are declarative. Never accept shaders, file paths or URLs.
use super::{Value, json, only_keys};

const PRESETS: &[&str] = &[
    "canvas",
    "studio",
    "daylight",
    "golden-hour",
    "night",
    "isometric",
];
const GROUNDS: &[&str] = &["none", "studio", "grass", "sand", "asphalt", "snow"];
const SHADOWS: &[&str] = &["none", "soft", "hard"];
const COLOR: &str = "^#[0-9a-fA-F]{6}$";

pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["preset"],"properties":{
        "preset":{"type":"string","enum":PRESETS},
        "background":{"type":"string","pattern":COLOR,"description":"Solid or upper sky color. Add horizon for a gradient."},
        "horizon":{"type":"string","pattern":COLOR},
        "ground":{"type":"string","enum":GROUNDS},
        "ground_color":{"type":"string","pattern":COLOR},
        "shadows":{"type":"string","enum":SHADOWS},
        "sky":{"type":"string","enum":["clear","cloudy"]},
        "sun_color":{"type":"string","pattern":COLOR},
        "sun_intensity":{"type":"number","minimum":0,"maximum":8},
        "sun_azimuth":{"type":"number","minimum":-360,"maximum":360,"description":"Degrees from +X toward +Y in Sculta coordinates"},
        "sun_elevation":{"type":"number","minimum":5,"maximum":90},
        "ambient":{"type":"number","minimum":0,"maximum":5},
        "fog":{"type":"number","minimum":0,"maximum":1},
        "grid":{"type":"boolean"}
    }})
}

pub(super) fn validate(args: &Value) -> Result<(), String> {
    let obj = args.as_object().ok_or("Expected environment settings.")?;
    let schema = schema();
    let fields = schema["properties"].as_object().unwrap();
    only_keys(obj, &fields.keys().map(String::as_str).collect::<Vec<_>>())?;
    if !obj.contains_key("preset") {
        return Err("Choose an environment preset.".into());
    }
    for (key, value) in obj {
        let rule = &fields[key];
        let valid = match rule["type"].as_str() {
            Some("boolean") => value.is_boolean(),
            Some("number") => value.as_f64().is_some_and(|v| {
                (rule["minimum"].as_f64().unwrap()..=rule["maximum"].as_f64().unwrap()).contains(&v)
            }),
            Some("string") if rule["pattern"] == COLOR => value
                .as_str()
                .and_then(|v| v.strip_prefix('#'))
                .is_some_and(|v| v.len() == 6 && v.bytes().all(|b| b.is_ascii_hexdigit())),
            _ => rule["enum"]
                .as_array()
                .is_some_and(|options| options.contains(value)),
        };
        if !valid {
            return Err(format!(
                "Invalid environment field '{key}'. Expected {rule}."
            ));
        }
    }
    Ok(())
}
