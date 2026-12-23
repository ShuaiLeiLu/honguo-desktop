//! Playback source ordering compatible with `src/native/source-order.js`.

pub const SOURCE_IDS: [&str; 3] = ["app_race", "app", "web"];
pub const DEFAULT_USER_SOURCE_ORDER: [&str; 3] = ["app_race", "app", "web"];
pub const LOCKED_SOURCE_IDS: [&str; 0] = [];

fn is_source_id(value: &str) -> bool {
    SOURCE_IDS.contains(&value)
}

pub fn normalize_source_order<I, S>(input: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut order: Vec<String> = Vec::new();
    for item in input {
        let id = item.as_ref().to_string();
        if is_source_id(&id) && !order.contains(&id) {
            order.push(id);
        }
    }
    for id in SOURCE_IDS {
        if !order.iter().any(|value| value == id) {
            order.push(id.to_string());
        }
    }
    order
}

pub fn normalize_user_source_order<I, S>(input: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    normalize_source_order(input)
}

pub fn normalize_disabled_sources<I, S, O, T>(input: I, order_input: O) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
    O: IntoIterator<Item = T>,
    T: AsRef<str>,
{
    let order = normalize_source_order(order_input);
    let mut disabled: Vec<String> = Vec::new();
    for item in input {
        let id = item.as_ref().to_string();
        if is_source_id(&id) && !disabled.contains(&id) {
            disabled.push(id);
        }
    }
    if disabled.len() >= SOURCE_IDS.len() {
        let keep_id = order
            .first()
            .cloned()
            .unwrap_or_else(|| SOURCE_IDS[0].to_string());
        return disabled.into_iter().filter(|id| *id != keep_id).collect();
    }
    disabled
}

pub fn get_enabled_source_order<O, T, D, U>(order_input: O, disabled_input: D) -> Vec<String>
where
    O: IntoIterator<Item = T>,
    T: AsRef<str>,
    D: IntoIterator<Item = U>,
    U: AsRef<str>,
{
    let order = normalize_source_order(order_input);
    let disabled = normalize_disabled_sources(disabled_input, order.iter().map(String::as_str));
    let enabled: Vec<String> = order
        .iter()
        .filter(|id| !disabled.iter().any(|d| d == *id))
        .cloned()
        .collect();
    if enabled.is_empty() {
        vec![order
            .first()
            .cloned()
            .unwrap_or_else(|| SOURCE_IDS[0].to_string())]
    } else {
        enabled
    }
}

#[derive(Debug, Clone)]
pub struct SourceOrderState {
    order: Vec<String>,
    disabled: Vec<String>,
}

impl Default for SourceOrderState {
    fn default() -> Self {
        Self {
            order: SOURCE_IDS.iter().map(|id| id.to_string()).collect(),
            disabled: Vec::new(),
        }
    }
}

impl SourceOrderState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_source_order<I, S>(&mut self, value: I) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.order = normalize_source_order(value);
        self.disabled = normalize_disabled_sources(
            self.disabled.clone(),
            self.order.iter().map(String::as_str),
        );
        self.order.clone()
    }

    pub fn source_order(&self) -> Vec<String> {
        self.order.clone()
    }

    pub fn set_disabled_sources<I, S>(&mut self, value: I) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.disabled = normalize_disabled_sources(value, self.order.iter().map(String::as_str));
        self.disabled.clone()
    }

    pub fn disabled_sources(&self) -> Vec<String> {
        self.disabled.clone()
    }

    pub fn enabled_source_order(&self) -> Vec<String> {
        get_enabled_source_order(
            self.order.iter().map(String::as_str),
            self.disabled.iter().map(String::as_str),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_order_and_appends_missing_providers() {
        let mut state = SourceOrderState::new();
        assert_eq!(state.source_order(), vec!["app_race", "app", "web"]);
        assert_eq!(
            normalize_source_order(["sdk", "bad", "openhongguo", "app"]),
            vec!["app", "app_race", "web"]
        );
        assert_eq!(
            normalize_source_order(Vec::<String>::new()),
            vec!["app_race", "app", "web"]
        );
        assert_eq!(
            state.set_source_order(["web", "app"]),
            vec!["web", "app", "app_race"]
        );
        assert_eq!(state.source_order(), vec!["web", "app", "app_race"]);
        state.set_source_order(["app_race", "app", "web"]);
    }

    #[test]
    fn disabled_sources_keep_at_least_one_enabled() {
        assert_eq!(
            normalize_disabled_sources(
                ["web", "bad", "openhongguo", "web"],
                ["app_race", "app", "web"]
            ),
            vec!["web"]
        );
        let mut state = SourceOrderState::new();
        state.set_source_order(["app_race", "app", "web"]);
        state.set_disabled_sources(["app", "web"]);
        assert_eq!(state.disabled_sources(), vec!["app", "web"]);
        assert_eq!(state.enabled_source_order(), vec!["app_race"]);
        state.set_disabled_sources(["app_race", "app", "web"]);
        assert_eq!(state.enabled_source_order(), vec!["app_race"]);
        state.set_disabled_sources(Vec::<String>::new());
        state.set_source_order(["app_race", "app", "web"]);
    }
}
