//! Search history and suggestions compatible with `src/searchHistory.js`.

use serde_json::Value;
use std::collections::VecDeque;

pub const STORAGE_KEY: &str = "hongguo-experience-preview:search-history";
pub const MAX_HISTORY: usize = 12;
pub const MAX_CATALOG_TITLES: usize = 300;

pub fn normalize_terms<I, S>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    for value in values {
        let trimmed = value.as_ref().trim().to_string();
        if trimmed.is_empty() || trimmed.chars().count() > 120 {
            continue;
        }
        if !out.contains(&trimmed) {
            out.push(trimmed);
        }
    }
    out
}

pub fn read_search_history(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let terms: Vec<String> = items
        .into_iter()
        .filter_map(|item| item.as_str().map(ToString::to_string))
        .collect();
    normalize_terms(terms)
        .into_iter()
        .take(MAX_HISTORY)
        .collect()
}

pub fn save_search_term(term: &str, previous: &[String]) -> Vec<String> {
    let mut input = vec![term.to_string()];
    input.extend(previous.iter().cloned());
    normalize_terms(input)
        .into_iter()
        .take(MAX_HISTORY)
        .collect()
}

pub fn remove_search_term(term: &str, history: &[String]) -> Vec<String> {
    history
        .iter()
        .filter(|value| value.as_str() != term)
        .cloned()
        .collect()
}

#[derive(Debug, Default)]
pub struct CatalogTitles {
    titles: VecDeque<String>,
}

impl CatalogTitles {
    pub fn remember(&mut self, results: &[Value]) {
        let titles: Vec<String> = results
            .iter()
            .filter_map(|item| {
                item.get("series_title")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
            .collect();
        for title in normalize_terms(titles) {
            if let Some(pos) = self.titles.iter().position(|item| *item == title) {
                self.titles.remove(pos);
            }
            self.titles.push_back(title);
        }
        while self.titles.len() > MAX_CATALOG_TITLES {
            self.titles.pop_front();
        }
    }

    pub fn titles(&self) -> Vec<String> {
        self.titles.iter().cloned().collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSuggestion {
    pub term: String,
    pub source: &'static str,
}

pub fn get_search_suggestions(
    keyword: &str,
    history: &[String],
    catalog_titles: &CatalogTitles,
) -> Vec<SearchSuggestion> {
    let query = keyword.trim().to_lowercase();
    let mut combined: Vec<String> = history.to_vec();
    combined.extend(catalog_titles.titles());
    let terms = normalize_terms(combined);
    terms
        .into_iter()
        .filter(|term| query.is_empty() || term.to_lowercase().contains(&query))
        .take(MAX_HISTORY)
        .map(|term| SearchSuggestion {
            source: if history.contains(&term) {
                "搜索历史"
            } else {
                "本次浏览过的剧名"
            },
            term,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_and_limits_history() {
        assert_eq!(
            normalize_terms(["  a ", "a", "", "b", "x".repeat(121).as_str()]),
            vec!["a", "b"]
        );
        let mut history = Vec::new();
        for i in 0..15 {
            history = save_search_term(&format!("term{i}"), &history);
        }
        assert_eq!(history.len(), 12);
        assert_eq!(history[0], "term14");
        assert_eq!(remove_search_term("term10", &history).len(), 11);
        assert!(read_search_history(Some("{bad")).is_empty());
        let terms = read_search_history(Some(r#"[" a ", "a", "", 1]"#));
        assert_eq!(terms, vec!["a"]);
    }

    #[test]
    fn suggests_history_before_catalog_titles() {
        let mut catalog = CatalogTitles::default();
        catalog.remember(&[
            json!({"series_title": "逆袭短剧"}),
            json!({"series_title": "霸总剧"}),
        ]);
        let history = vec!["逆袭短剧".to_string(), "别的".to_string()];
        let all = get_search_suggestions("", &history, &catalog);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].source, "搜索历史");
        let filtered = get_search_suggestions("霸总", &history, &catalog);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].term, "霸总剧");
        assert_eq!(filtered[0].source, "本次浏览过的剧名");
    }

    #[test]
    fn catalog_titles_deduplicate_and_cap() {
        let mut catalog = CatalogTitles::default();
        for i in 0..350 {
            catalog.remember(&[json!({"series_title": format!("剧{i}")})]);
        }
        assert_eq!(catalog.titles().len(), 300);
        assert_eq!(catalog.titles()[0], "剧50");
        catalog.remember(&[json!({"series_title": "剧50"})]);
        assert_eq!(catalog.titles().last().unwrap(), "剧50");
    }
}
