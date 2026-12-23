//! Window layout calculations compatible with `src/native/window-layout.js`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_INITIAL_WIDTH: i64 = 1680;
pub const DEFAULT_INITIAL_HEIGHT: i64 = 1040;
pub const INITIAL_WINDOW_MARGIN: i64 = 8;
pub const WINDOW_STATE_SCHEMA_VERSION: i64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Bounds {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WorkArea {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

pub fn fit_initial_window_bounds(work_area: WorkArea) -> Bounds {
    let margin_x = if work_area.width >= 960 {
        INITIAL_WINDOW_MARGIN
    } else {
        0
    };
    let margin_y = if work_area.height >= 640 {
        INITIAL_WINDOW_MARGIN
    } else {
        0
    };
    let width = (DEFAULT_INITIAL_WIDTH.min(work_area.width - margin_x * 2)).max(1);
    let height = (DEFAULT_INITIAL_HEIGHT.min(work_area.height - margin_y * 2)).max(1);
    Bounds {
        x: work_area.x + js_round((work_area.width - width) as f64 / 2.0) as i64,
        y: work_area.y + js_round((work_area.height - height) as f64 / 2.0) as i64,
        width,
        height,
    }
}

pub fn fit_window_bounds(
    mode: &str,
    current: Bounds,
    work_area: WorkArea,
    previous: Option<Bounds>,
) -> Result<Bounds, String> {
    if !["portrait", "landscape"].contains(&mode) {
        return Err("Invalid window layout".to_string());
    }
    let height = if mode == "portrait" {
        previous.map(|p| p.height).unwrap_or(940)
    } else {
        previous.map(|p| p.height).unwrap_or(DEFAULT_INITIAL_HEIGHT)
    }
    .min(work_area.height);
    let fallback_width = if mode == "portrait" {
        (height as f64 * 0.74).round() as i64
    } else {
        DEFAULT_INITIAL_WIDTH
    };
    let fallback_width = if mode == "portrait" {
        fallback_width.min(620)
    } else {
        fallback_width
    };
    let width = previous
        .map(|p| p.width)
        .unwrap_or(fallback_width)
        .min(work_area.width);
    let (origin_x, origin_y) = if mode == "landscape" && previous.is_some() {
        let p = previous.unwrap();
        (p.x, p.y)
    } else {
        (
            current.x + js_round((current.width - width) as f64 / 2.0) as i64,
            current.y + js_round((current.height - height) as f64 / 2.0) as i64,
        )
    };
    let x = origin_x
        .max(work_area.x)
        .min(work_area.x + work_area.width - width);
    let y = origin_y
        .max(work_area.y)
        .min(work_area.y + work_area.height - height);
    Ok(Bounds {
        x,
        y,
        width,
        height,
    })
}

pub fn fit_immersive_bounds(work_area: WorkArea) -> Bounds {
    fit_initial_window_bounds(work_area)
}

/// Window resizing changes available space, never the user's chosen text size.
pub fn get_window_scale(value: Option<f64>) -> f64 {
    match value {
        Some(v) if v.is_finite() => v.clamp(0.5, 2.0),
        _ => 1.0,
    }
}

pub fn save_window_zoom(current_scale: Option<f64>, direction: &str) -> Result<f64, String> {
    if !["in", "out", "reset"].contains(&direction) {
        return Err("Invalid zoom direction".to_string());
    }
    let current = get_window_scale(current_scale);
    let next = if direction == "reset" {
        1.0
    } else {
        let delta = if direction == "in" { 0.1 } else { -0.1 };
        // JS Math.round((current + delta) * 10) / 10
        (js_round((current + delta) * 10.0)) / 10.0
    };
    Ok(get_window_scale(Some(next)))
}

pub fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

pub fn valid_bounds(bounds: &Bounds) -> bool {
    let limit = 2_147_483_647i64;
    [bounds.x, bounds.y, bounds.width, bounds.height]
        .iter()
        .all(|value| value.abs() <= limit)
        && bounds.width > 0
        && bounds.height > 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowState {
    #[serde(rename = "schemaVersion")]
    pub schema_version: i64,
    pub bounds: Bounds,
    #[serde(rename = "displayId")]
    pub display_id: i64,
    pub layout: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: i64,
    #[serde(rename = "workArea")]
    pub work_area: WorkArea,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredWindow {
    pub layout: String,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    #[serde(rename = "minWidth")]
    pub min_width: i64,
    #[serde(rename = "minHeight")]
    pub min_height: i64,
}

fn bounds_from_value(value: &Value) -> Option<Bounds> {
    let obj = value.as_object()?;
    let read = |key: &str| -> Option<i64> {
        let n = obj.get(key)?;
        if let Some(i) = n.as_i64() {
            Some(i)
        } else if let Some(f) = n.as_f64() {
            if is_safe_integer(f) {
                Some(f as i64)
            } else {
                None
            }
        } else {
            None
        }
    };
    let bounds = Bounds {
        x: read("x")?,
        y: read("y")?,
        width: read("width")?,
        height: read("height")?,
    };
    if valid_bounds(&bounds) {
        Some(bounds)
    } else {
        None
    }
}

pub fn restore_main_window_bounds(
    saved: Option<&Value>,
    displays: &[DisplayInfo],
) -> Option<RestoredWindow> {
    let saved = saved?;
    let obj = saved.as_object()?;
    let schema = obj.get("schemaVersion").and_then(Value::as_i64)?;
    if schema != WINDOW_STATE_SCHEMA_VERSION {
        return None;
    }
    let bounds = bounds_from_value(obj.get("bounds")?)?;
    let display_id = obj.get("displayId").and_then(Value::as_i64);
    let display = display_id
        .and_then(|id| displays.iter().find(|item| item.id == id))
        .or_else(|| displays.first())?;
    let layout = obj
        .get("layout")
        .and_then(Value::as_str)
        .filter(|value| ["portrait", "landscape"].contains(value))
        .unwrap_or("landscape");
    let fitted = fit_window_bounds(layout, bounds, display.work_area, Some(bounds)).ok()?;
    Some(RestoredWindow {
        layout: layout.to_string(),
        x: fitted.x,
        y: fitted.y,
        width: fitted.width,
        height: fitted.height,
        min_width: if layout == "portrait" { 420 } else { 900 }.min(fitted.width),
        min_height: if layout == "portrait" { 560 } else { 620 }.min(fitted.height),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_window_is_centered_and_clamped_to_work_area() {
        let bounds = fit_initial_window_bounds(WorkArea {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        });
        assert_eq!(
            bounds,
            Bounds {
                x: 8,
                y: 8,
                width: 1424,
                height: 884
            }
        );
        let small = fit_initial_window_bounds(WorkArea {
            x: 10,
            y: 20,
            width: 800,
            height: 500,
        });
        assert_eq!(
            small,
            Bounds {
                x: 10,
                y: 20,
                width: 800,
                height: 500
            }
        );
    }

    #[test]
    fn portrait_and_landscape_restore_use_previous_or_center() {
        let work = WorkArea {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        };
        let current = Bounds {
            x: 100,
            y: 100,
            width: 1200,
            height: 800,
        };
        let portrait = fit_window_bounds("portrait", current, work, None).unwrap();
        assert_eq!(portrait.height, 900);
        assert_eq!(portrait.width, 620);
        assert_eq!(portrait.x, 100 + (1200 - 620) / 2);
        assert_eq!(portrait.y, 0);

        let prev = Bounds {
            x: 40,
            y: 50,
            width: 1000,
            height: 700,
        };
        let landscape = fit_window_bounds("landscape", current, work, Some(prev)).unwrap();
        assert_eq!(landscape, prev);
        assert!(fit_window_bounds("bogus", current, work, None).is_err());
    }

    #[test]
    fn zoom_and_restore_respect_schema_and_scale_limits() {
        assert_eq!(get_window_scale(Some(9.0)), 2.0);
        assert_eq!(get_window_scale(Some(0.1)), 0.5);
        assert_eq!(get_window_scale(None), 1.0);
        assert_eq!(save_window_zoom(Some(1.0), "in").unwrap(), 1.1);
        assert_eq!(save_window_zoom(Some(1.0), "out").unwrap(), 0.9);
        assert_eq!(save_window_zoom(Some(1.4), "reset").unwrap(), 1.0);
        assert!(save_window_zoom(Some(1.0), "sideways").is_err());

        let displays = [DisplayInfo {
            id: 7,
            work_area: WorkArea {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            },
        }];
        let saved = serde_json::json!({
            "schemaVersion": 2,
            "bounds": {"x": 100, "y": 50, "width": 1200, "height": 800},
            "displayId": 7,
            "layout": "portrait"
        });
        let restored = restore_main_window_bounds(Some(&saved), &displays).unwrap();
        assert_eq!(restored.layout, "portrait");
        assert_eq!(restored.min_width, 420);
        assert_eq!(restored.min_height, 560);

        let old =
            serde_json::json!({"schemaVersion": 1, "bounds": saved["bounds"], "displayId": 7});
        assert!(restore_main_window_bounds(Some(&old), &displays).is_none());
    }
}
