//! Playback shortcut model compatible with `src/shortcuts.js`.

use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

pub const SHORTCUT_STORAGE_KEY: &str = "hongguo:preview:playback-shortcuts:v1";
pub const SHORTCUT_EVENT: &str = "hongguo:playback-shortcuts-changed";
pub const SHORTCUT_SPEED_STEPS: [f64; 4] = [0.25, 0.5, 0.75, 1.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutAction {
    pub id: &'static str,
    pub label: &'static str,
    pub key: &'static str,
    pub repeat: bool,
}

pub const SHORTCUT_ACTIONS: [ShortcutAction; 10] = [
    ShortcutAction {
        id: "play",
        label: "播放 / 暂停",
        key: "space",
        repeat: false,
    },
    ShortcutAction {
        id: "holdSpeed",
        label: "长按临时 2 倍速",
        key: "space",
        repeat: false,
    },
    ShortcutAction {
        id: "backward",
        label: "快退 5 秒",
        key: "arrowleft",
        repeat: true,
    },
    ShortcutAction {
        id: "forward",
        label: "快进 5 秒",
        key: "arrowright",
        repeat: true,
    },
    ShortcutAction {
        id: "previous",
        label: "上一集",
        key: "arrowup",
        repeat: false,
    },
    ShortcutAction {
        id: "next",
        label: "下一集",
        key: "arrowdown",
        repeat: false,
    },
    ShortcutAction {
        id: "autoNext",
        label: "切换连播",
        key: "a",
        repeat: false,
    },
    ShortcutAction {
        id: "slower",
        label: "减速播放",
        key: "s",
        repeat: true,
    },
    ShortcutAction {
        id: "faster",
        label: "加速播放",
        key: "d",
        repeat: true,
    },
    ShortcutAction {
        id: "fullscreen",
        label: "切换全屏",
        key: "f",
        repeat: false,
    },
];

pub const DEFAULT_SPEED_STEP: f64 = 0.25;

fn key_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(shift\+)?([a-z0-9]|space|arrowleft|arrowright|arrowup|arrowdown)$").unwrap()
    })
}

pub fn default_shortcuts() -> HashMap<String, String> {
    let mut map = HashMap::new();
    for action in SHORTCUT_ACTIONS {
        map.insert(action.id.to_string(), action.key.to_string());
    }
    map.insert("speedStep".to_string(), "0.25".to_string());
    map
}

pub fn normalize_speed_step(value: Option<f64>) -> f64 {
    match value {
        Some(number) if SHORTCUT_SPEED_STEPS.contains(&number) => number,
        _ => DEFAULT_SPEED_STEP,
    }
}

pub fn adjust_playback_rate(rate: Option<f64>, action: &str, speed_step: Option<f64>) -> f64 {
    let current = rate.filter(|value| value.is_finite()).unwrap_or(1.0);
    let step = normalize_speed_step(speed_step);
    let delta = if action == "slower" { -step } else { step };
    (current + delta).clamp(0.25, 4.0)
}

#[derive(Debug, Clone, Default)]
pub struct KeyEvent {
    pub key: String,
    pub code: String,
    pub meta_key: bool,
    pub ctrl_key: bool,
    pub alt_key: bool,
    pub shift_key: bool,
    pub is_composing: bool,
}

pub fn shortcut_key(event: &KeyEvent) -> Option<String> {
    if event.meta_key || event.ctrl_key || event.alt_key || event.is_composing {
        return None;
    }
    let mut key = event.key.to_lowercase();
    if event.code == "Space" || key == " " {
        key = "space".to_string();
    } else if event.code.len() == 4
        && event.code.starts_with("Key")
        && event.code.as_bytes()[3].is_ascii_uppercase()
    {
        key = event.code[3..].to_lowercase();
    } else if event.code.len() == 6
        && event.code.starts_with("Digit")
        && event.code.as_bytes()[5].is_ascii_digit()
    {
        key = event.code[5..].to_string();
    }
    let value = if event.shift_key {
        format!("shift+{key}")
    } else {
        key
    };
    if key_pattern().is_match(&value) && value != "shift+space" {
        Some(value)
    } else {
        None
    }
}

fn format_key_name(key: &str) -> String {
    match key {
        "space" => "空格".to_string(),
        "arrowleft" => "←".to_string(),
        "arrowright" => "→".to_string(),
        "arrowup" => "↑".to_string(),
        "arrowdown" => "↓".to_string(),
        "shift" => "Shift".to_string(),
        other => other.to_uppercase(),
    }
}

pub fn format_shortcut(value: &str, translate: Option<&dyn Fn(&str) -> String>) -> String {
    value
        .split('+')
        .map(|key| {
            let name = format_key_name(key);
            match translate {
                Some(translate) => translate(&name),
                None => name,
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn valid_binding_key(key: &str) -> bool {
    key_pattern().is_match(key) && key != "shift+space"
}

pub fn validate_shortcuts(
    bindings: &HashMap<String, String>,
    translate: Option<&dyn Fn(&str) -> String>,
) -> Result<(), String> {
    let label = |text: &str| match translate {
        Some(translate) => translate(text),
        None => text.to_string(),
    };
    let mut seen: HashMap<&str, &ShortcutAction> = HashMap::new();
    for action in &SHORTCUT_ACTIONS {
        let Some(key) = bindings.get(action.id) else {
            return Err(format!("{}的按键不可用", label(action.label)));
        };
        if !valid_binding_key(key) {
            return Err(format!("{}的按键不可用", label(action.label)));
        }
        if let Some(previous) = seen.get(key.as_str()) {
            if !(previous.id == "play" && action.id == "holdSpeed") {
                return Err(format!("与「{}」冲突，请换一个按键", label(previous.label)));
            }
        }
        seen.insert(key.as_str(), action);
    }
    Ok(())
}

fn parse_bindings(value: &Value) -> Option<HashMap<String, String>> {
    let obj = value.as_object()?;
    let mut map = HashMap::new();
    for (key, item) in obj {
        if let Some(text) = item.as_str() {
            map.insert(key.clone(), text.to_string());
        } else if key == "speedStep" {
            if let Some(number) = item.as_f64() {
                map.insert(key.clone(), number.to_string());
            }
        }
    }
    // JS: if stored.holdSpeed === undefined, use stored.play.
    if !obj.contains_key("holdSpeed") {
        if let Some(play) = obj.get("play").and_then(Value::as_str) {
            map.insert("holdSpeed".to_string(), play.to_string());
        }
    }
    Some(map)
}

pub fn read_shortcuts_json(raw: Option<&str>) -> HashMap<String, String> {
    if let Some(raw) = raw {
        if let Ok(value) = serde_json::from_str::<Value>(raw) {
            if let Some(mut bindings) = parse_bindings(&value) {
                if validate_shortcuts(&bindings, None).is_ok() {
                    let mut result = HashMap::new();
                    for action in SHORTCUT_ACTIONS {
                        result.insert(
                            action.id.to_string(),
                            bindings.get(action.id).cloned().unwrap_or_default(),
                        );
                    }
                    let step = bindings
                        .get("speedStep")
                        .and_then(|v| v.parse::<f64>().ok());
                    result.insert(
                        "speedStep".to_string(),
                        normalize_speed_step(step).to_string(),
                    );
                    return result;
                }
            }
        }
    }
    default_shortcuts()
}

pub fn save_shortcuts_json(bindings: &HashMap<String, String>) -> Result<String, String> {
    validate_shortcuts(bindings, None)?;
    let mut map = Map::new();
    for action in SHORTCUT_ACTIONS {
        map.insert(
            action.id.to_string(),
            Value::String(bindings.get(action.id).cloned().unwrap_or_default()),
        );
    }
    let step = bindings
        .get("speedStep")
        .and_then(|value| value.parse::<f64>().ok());
    map.insert(
        "speedStep".to_string(),
        serde_json::json!(normalize_speed_step(step)),
    );
    serde_json::to_string(&Value::Object(map)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn adjusts_playback_rate_with_configured_step_and_limits() {
        assert_eq!(adjust_playback_rate(Some(1.0), "faster", None), 1.25);
        assert_eq!(adjust_playback_rate(Some(1.0), "slower", Some(0.5)), 0.5);
        assert_eq!(adjust_playback_rate(Some(4.0), "faster", None), 4.0);
        assert_eq!(adjust_playback_rate(Some(0.25), "slower", None), 0.25);
        assert_eq!(adjust_playback_rate(None, "faster", Some(9.0)), 1.25);
    }

    #[test]
    fn normalizes_key_events_and_formats_shortcuts() {
        let event = KeyEvent {
            key: " ".to_string(),
            code: "Space".to_string(),
            shift_key: false,
            ..Default::default()
        };
        assert_eq!(shortcut_key(&event), Some("space".to_string()));
        let shifted = KeyEvent {
            key: "F".to_string(),
            code: "KeyF".to_string(),
            shift_key: true,
            ..Default::default()
        };
        assert_eq!(shortcut_key(&shifted), Some("shift+f".to_string()));
        let blocked = KeyEvent {
            key: " ".to_string(),
            code: "Space".to_string(),
            shift_key: true,
            ..Default::default()
        };
        assert_eq!(shortcut_key(&blocked), None);
        let ctrl = KeyEvent {
            key: "a".to_string(),
            code: "KeyA".to_string(),
            ctrl_key: true,
            ..Default::default()
        };
        assert_eq!(shortcut_key(&ctrl), None);
        assert_eq!(format_shortcut("shift+arrowleft", None), "Shift + ←");
    }

    #[test]
    fn validates_conflicts_reads_and_saves_bindings() {
        let mut bindings = default_shortcuts();
        assert!(validate_shortcuts(&bindings, None).is_ok());
        // play and holdSpeed may share space; other conflicts fail.
        bindings.insert("holdSpeed".to_string(), "space".to_string());
        assert!(validate_shortcuts(&bindings, None).is_ok());
        bindings.insert("next".to_string(), "space".to_string());
        let error = validate_shortcuts(&bindings, None).unwrap_err();
        assert!(error.contains("冲突"));
        bindings.insert("next".to_string(), "arrowdown".to_string());
        bindings.insert("fullscreen".to_string(), "shift+space".to_string());
        assert!(validate_shortcuts(&bindings, None).is_err());

        let saved = save_shortcuts_json(&default_shortcuts()).unwrap();
        assert!(saved.contains("\"play\":\"space\""));
        let read = read_shortcuts_json(Some(&saved));
        assert_eq!(read.get("play").unwrap(), "space");
        assert_eq!(read.get("holdSpeed").unwrap(), "space");
        assert_eq!(read.get("speedStep").unwrap(), "0.25");

        // Missing holdSpeed inherits play; corrupt JSON falls back to defaults.
        let legacy = r#"{"play":"space","backward":"arrowleft","forward":"arrowright","previous":"arrowup","next":"arrowdown","autoNext":"a","slower":"s","faster":"d","fullscreen":"f","speedStep":0.5}"#;
        let read = read_shortcuts_json(Some(legacy));
        assert_eq!(read.get("holdSpeed").unwrap(), "space");
        assert_eq!(read.get("speedStep").unwrap(), "0.5");
        assert_eq!(
            read_shortcuts_json(Some("{bad")).get("play").unwrap(),
            "space"
        );
    }

    #[test]
    fn default_map_matches_action_keys() {
        let defaults = default_shortcuts();
        assert_eq!(defaults.len(), SHORTCUT_ACTIONS.len() + 1);
        let pairs = map(&[("play", "space")]);
        assert_eq!(pairs.get("play").unwrap(), "space");
    }
}
