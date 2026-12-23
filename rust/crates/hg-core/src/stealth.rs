//! Stealth mini-window wake region validation compatible with `src/native/stealth-region.js`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StealthWakeRegion {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub fn default_stealth_wake_region() -> StealthWakeRegion {
    StealthWakeRegion {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    }
}

const KEYS: [&str; 4] = ["x", "y", "width", "height"];

pub fn validate_stealth_wake_region_value(value: &Value) -> Result<StealthWakeRegion, String> {
    let error = || "小窗唤醒区域无效：区域须在窗口内，宽高至少为 6%".to_string();
    let err_msg = "小窗唤醒区域无效：区域须在窗口内，宽高至少为 5%";
    let obj = value.as_object().ok_or_else(|| err_msg.to_string())?;
    if obj.len() != KEYS.len() || !KEYS.iter().all(|key| obj.contains_key(*key)) {
        return Err(err_msg.to_string());
    }
    let mut values = [0.0f64; 4];
    for (index, key) in KEYS.iter().enumerate() {
        let number = obj
            .get(*key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .ok_or_else(|| err_msg.to_string())?;
        values[index] = number;
    }
    let (x, y, width, height) = (values[0], values[1], values[2], values[3]);
    if x < 0.0 || y < 0.0 || width < 0.05 || height < 0.05 || x + width > 1.0 || y + height > 1.0 {
        let _ = error;
        return Err(err_msg.to_string());
    }
    Ok(StealthWakeRegion {
        x,
        y,
        width,
        height,
    })
}

pub fn validate_stealth_wake_region(
    region: &StealthWakeRegion,
) -> Result<StealthWakeRegion, String> {
    let value = serde_json::to_value(region).map_err(|e| e.to_string())?;
    validate_stealth_wake_region_value(&value)
}

pub fn normalize_stealth_wake_region(value: &Value) -> StealthWakeRegion {
    validate_stealth_wake_region_value(value).unwrap_or_else(|_| default_stealth_wake_region())
}

pub fn normalize_stealth_wake_region_opt(value: Option<&Value>) -> StealthWakeRegion {
    value
        .map(normalize_stealth_wake_region)
        .unwrap_or_else(default_stealth_wake_region)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_region_boundaries() {
        let full = json!({"x": 0, "y": 0, "width": 1, "height": 1});
        assert_eq!(
            validate_stealth_wake_region_value(&full).unwrap(),
            default_stealth_wake_region()
        );
        let custom = json!({"x": 0.2, "y": 0.3, "width": 0.5, "height": 0.6});
        assert_eq!(
            validate_stealth_wake_region_value(&custom).unwrap(),
            StealthWakeRegion {
                x: 0.2,
                y: 0.3,
                width: 0.5,
                height: 0.6
            }
        );
        for invalid in [
            json!(null),
            json!([]),
            json!({}),
            json!({"x": "0", "y": 0, "width": 1, "height": 1}),
            json!({"x": -0.1, "y": 0, "width": 1, "height": 1}),
            json!({"x": 0.1, "y": 0.1, "width": 1, "height": 1}),
            json!({"x": 0, "y": 0, "width": 0.049, "height": 1}),
            json!({"x": 0, "y": 0, "width": 1, "height": 1, "extra": 1}),
        ] {
            assert!(
                validate_stealth_wake_region_value(&invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn corrupt_values_fall_back_to_full_window() {
        assert_eq!(
            normalize_stealth_wake_region(&json!({"x": -1, "y": 0, "width": 1, "height": 1})),
            default_stealth_wake_region()
        );
        assert_eq!(
            normalize_stealth_wake_region(
                &json!({"x": 0.95, "y": 0.95, "width": 0.05, "height": 0.05})
            )
            .x,
            0.95
        );
    }
}
