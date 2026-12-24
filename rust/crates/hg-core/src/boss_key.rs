//! Boss key accelerator normalization compatible with `src/native/boss-key.js`.

use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BossKeyConfig {
    pub enabled: bool,
    pub accelerator: String,
}

pub fn default_boss_key() -> BossKeyConfig {
    BossKeyConfig {
        enabled: false,
        accelerator: "CommandOrControl+Shift+H".to_string(),
    }
}

fn key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:[A-Z0-9]|F(?:[1-9]|1[0-2])|SPACE)$").unwrap())
}

fn f_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^F\d+$").unwrap())
}

pub fn normalize_boss_key(
    enabled: bool,
    accelerator: &str,
    platform: &str,
) -> Result<BossKeyConfig, String> {
    if accelerator.len() > 80 {
        return Err("老板键设置无效".to_string());
    }
    let parts_raw: Vec<String> = accelerator
        .split('+')
        .map(|part| part.trim().to_string())
        .collect();
    let mut parts = parts_raw;
    let key = parts.pop().unwrap_or_default().to_uppercase();
    let mut modifiers: Vec<String> = Vec::new();
    for part in parts {
        let mapped = match part.to_lowercase().as_str() {
            "ctrl" | "control" => "Control",
            "cmd" | "command" | "meta" => "Command",
            "commandorcontrol" | "cmdorctrl" => "CommandOrControl",
            "alt" | "option" => "Alt",
            "shift" => "Shift",
            _ => "",
        };
        if mapped.is_empty() {
            modifiers.push(String::new());
            continue;
        }
        let resolved = if mapped == "CommandOrControl" {
            if platform == "darwin" {
                "Command"
            } else {
                "Control"
            }
        } else {
            mapped
        };
        modifiers.push(resolved.to_string());
    }
    let invalid_key = !key_re().is_match(&key);
    let invalid_modifier = modifiers.iter().any(|part| part.is_empty());
    let unique_modifiers: std::collections::BTreeSet<&String> = modifiers.iter().collect();
    let duplicate_modifier = unique_modifiers.len() != modifiers.len();
    let has_non_shift_modifier = modifiers.iter().any(|part| part != "Shift");
    if invalid_key
        || invalid_modifier
        || duplicate_modifier
        || (!f_key_re().is_match(&key) && !has_non_shift_modifier)
    {
        return Err("请使用 Ctrl、Cmd 或 Alt 组合键，或 F1–F12；不能使用普通单键".to_string());
    }
    let modifier_order = ["Control", "Command", "Alt", "Shift"];
    modifiers.sort_by_key(|item| modifier_order.iter().position(|m| m == item).unwrap_or(99));
    let key_label = if key == "SPACE" {
        "Space".to_string()
    } else {
        key
    };
    let mut normalized_parts = modifiers;
    normalized_parts.push(key_label);
    Ok(BossKeyConfig {
        enabled,
        accelerator: normalized_parts.join("+"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_modifiers_and_rejects_unsafe_keys() {
        let result = normalize_boss_key(true, "shift+cmdorctrl+h", "win32").unwrap();
        assert_eq!(result.accelerator, "Control+Shift+H");
        let mac = normalize_boss_key(true, "CommandOrControl+Shift+H", "darwin").unwrap();
        assert_eq!(mac.accelerator, "Command+Shift+H");
        let fkey = normalize_boss_key(false, "alt+F12", "linux").unwrap();
        assert_eq!(fkey.accelerator, "Alt+F12");
        assert!(normalize_boss_key(true, "H", "linux").is_err());
        assert!(normalize_boss_key(true, "Shift+H", "linux").is_err());
        assert!(normalize_boss_key(true, "Control+Control+H", "linux").is_err());
        assert!(
            normalize_boss_key(true, "CommandOrControl+Shift+Space", "win32")
                .unwrap()
                .accelerator
                == "Control+Shift+Space"
        );
    }
}
