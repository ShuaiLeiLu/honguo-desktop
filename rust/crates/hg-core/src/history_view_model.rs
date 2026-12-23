use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn source_of_id(id: &str) -> String {
    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
        return "hongguo".into();
    }
    let parts: Vec<&str> = id.split(':').collect();
    let n = if id.starts_with("xifan:") || id.starts_with("custom:") {
        2
    } else {
        1
    };
    parts.into_iter().take(n).collect::<Vec<_>>().join(":")
}

pub fn group_history(rows: &[Value], decisions: &Value) -> Vec<Vec<Value>> {
    let mut parent: HashMap<String, String> = rows
        .iter()
        .map(|r| {
            let id = r
                .get("series_id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    _ => v.to_string(),
                })
                .unwrap_or_default();
            (id.clone(), id)
        })
        .collect();
    let decision_of = |id: &str| -> Option<Value> { decisions.get(id).cloned() };
    let valid_target = |id: &str, parent: &HashMap<String, String>| -> bool {
        let Some(Value::String(target)) = decision_of(id) else {
            return false;
        };
        parent.contains_key(&target)
            && source_of_id(id) == source_of_id(&target)
            && decision_of(&target) != Some(Value::Null)
    };
    fn root(id: &str, parent: &mut HashMap<String, String>) -> String {
        let mut path = Vec::new();
        let mut cur = id.to_string();
        while parent.get(&cur).map(|p| p != &cur).unwrap_or(false) {
            path.push(cur.clone());
            cur = parent.get(&cur).unwrap().clone();
        }
        for child in path {
            parent.insert(child, cur.clone());
        }
        cur
    }
    let mut families: HashMap<String, String> = HashMap::new();
    let mut joins: Vec<(String, String)> = Vec::new();
    for row in rows {
        let id = row
            .get("series_id")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                _ => v.to_string(),
            })
            .unwrap_or_default();
        if decision_of(&id) == Some(Value::Null) || valid_target(&id, &parent) {
            continue;
        }
        if let Some(family) = row
            .get("family")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            let key = format!("{}\0{}", source_of_id(&id), family);
            if let Some(leader) = families.get(&key) {
                joins.push((id.clone(), leader.clone()));
            } else {
                families.insert(key, id.clone());
            }
        }
    }
    for (id, target) in joins {
        if parent.contains_key(&id) && parent.contains_key(&target) {
            let rb = root(&target, &mut parent);
            let ra = root(&id, &mut parent);
            if let Some(p) = parent.get_mut(&rb) {
                *p = ra;
            }
        }
    }
    if let Some(obj) = decisions.as_object() {
        for (id, _) in obj {
            if valid_target(id, &parent) {
                let target = match decision_of(id) {
                    Some(Value::String(s)) => s,
                    _ => continue,
                };
                let rb = root(&target, &mut parent);
                let ra = root(id, &mut parent);
                if let Some(p) = parent.get_mut(&rb) {
                    *p = ra;
                }
            }
        }
    }
    let mut groups: HashMap<String, Vec<Value>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for row in rows {
        let id = row
            .get("series_id")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                _ => v.to_string(),
            })
            .unwrap_or_default();
        let key = root(&id, &mut parent);
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(row.clone());
    }
    order
        .into_iter()
        .map(|k| {
            let mut items = groups.remove(&k).unwrap_or_default();
            items.sort_by(|a, b| {
                let sa = a.get("season").and_then(|v| v.as_f64()).unwrap_or(1.0);
                let sb = b.get("season").and_then(|v| v.as_f64()).unwrap_or(1.0);
                let ta = a.get("updatedAt").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let tb = b.get("updatedAt").and_then(|v| v.as_f64()).unwrap_or(0.0);
                sb.partial_cmp(&sa)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal))
            });
            items
        })
        .collect()
}

fn sid(v: &Value) -> String {
    v.get("series_id")
        .map(|x| match x {
            Value::String(s) => s.clone(),
            _ => x.to_string(),
        })
        .unwrap_or_default()
}

pub fn history_group_suggestions(items: &[Value]) -> Value {
    let members: HashSet<String> = items.iter().map(sid).collect();
    let mut sequels: Vec<Value> = Vec::new();
    let mut sequel_ids: HashSet<String> = HashSet::new();
    let mut similar: Vec<Value> = Vec::new();
    let mut similar_ids: HashSet<String> = HashSet::new();
    let mut has_unread = false;
    for row in items {
        let origin = row.clone();
        let unread: HashSet<String> = row
            .get("unreadSequelIds")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(cands) = row.get("sequels").and_then(|v| v.as_array()) {
            for c in cands {
                let id = sid(c);
                if members.contains(&id) {
                    continue;
                }
                if sequel_ids.insert(id.clone()) {
                    let mut obj = c.as_object().cloned().unwrap_or_default();
                    obj.insert("origin".into(), origin.clone());
                    sequels.push(Value::Object(obj));
                }
                if unread.contains(&sid(c)) {
                    has_unread = true;
                }
            }
        }
        if let Some(cands) = row.get("similarSeries").and_then(|v| v.as_array()) {
            for c in cands {
                let id = sid(c);
                if !members.contains(&id) && similar_ids.insert(id.clone()) {
                    let mut obj = c.as_object().cloned().unwrap_or_default();
                    obj.insert("origin".into(), origin.clone());
                    similar.push(Value::Object(obj));
                }
            }
        }
    }
    let filtered: Vec<Value> = similar
        .into_iter()
        .filter(|c| !sequel_ids.contains(&sid(c)))
        .collect();
    json!({"sequels": sequels, "similarSeries": filtered, "hasUnreadSequels": has_unread})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_families_and_respects_exclusions() {
        let rows = vec![
            json!({"series_id":"1","family":"a","season":1,"updatedAt":2}),
            json!({"series_id":"2","family":"a","season":2,"updatedAt":1}),
            json!({"series_id":"3","family":"b","season":1,"updatedAt":3}),
        ];
        let groups = group_history(&rows, &json!({}));
        assert_eq!(groups.len(), 2);
        assert_eq!(sid(&groups[0][0]), "2");
        assert_eq!(sid(&groups[0][1]), "1");
        assert_eq!(group_history(&rows, &json!({"1":null})).len(), 3);
        assert_eq!(group_history(&rows, &json!({"3":"2"})).len(), 1);
        assert_eq!(group_history(&rows, &json!({"3":"missing"})).len(), 2);
    }

    #[test]
    fn groups_stay_within_provider_and_missing_targets_fallback() {
        let rows = vec![
            json!({"series_id":"1","family":"a","season":1,"updatedAt":2}),
            json!({"series_id":"2","family":"a","season":2,"updatedAt":1}),
            json!({"series_id":"hema:3","family":"hema:b","season":1,"updatedAt":3}),
        ];
        let g = group_history(&rows, &json!({"1":"removed"}));
        assert_eq!(
            g.iter().map(|x| sid(&x[0])).collect::<Vec<_>>(),
            vec!["2", "hema:3"]
        );
        assert_eq!(group_history(&rows, &json!({"hema:3":"2"})).len(), 2);
        for kind in ["xifan", "custom"] {
            let rows = vec![
                json!({"series_id":format!("{kind}:a:1"),"family":"same","season":1}),
                json!({"series_id":format!("{kind}:b:2"),"family":"same","season":2}),
            ];
            assert_eq!(group_history(&rows, &json!({})).len(), 2);
            let d = json!({format!("{kind}:a:1"): format!("{kind}:b:2")});
            assert_eq!(group_history(&rows, &d).len(), 2);
        }
    }

    #[test]
    fn suggestions_dedup_and_unread_flag() {
        let first = json!({"series_id":"1","sequels":[{"series_id":"2"},{"series_id":"3","series_title":"新季"}],"unreadSequelIds":["2","3"]});
        let second = json!({"series_id":"2","sequels":[{"series_id":"3","series_title":"新季旧名"}],"unreadSequelIds":["3"],"similarSeries":[{"series_id":"1"},{"series_id":"3"},{"series_id":"4","series_title":"相近剧"}]});
        let state = history_group_suggestions(&[first, second]);
        assert_eq!(state["sequels"].as_array().unwrap().len(), 1);
        assert_eq!(sid(&state["sequels"][0]), "3");
        assert_eq!(state["sequels"][0]["origin"]["series_id"], "1");
        assert_eq!(state["similarSeries"].as_array().unwrap().len(), 1);
        assert_eq!(sid(&state["similarSeries"][0]), "4");
        assert_eq!(state["similarSeries"][0]["origin"]["series_id"], "2");
        assert_eq!(state["hasUnreadSequels"], true);
        let first = json!({"series_id":"1","sequels":[{"series_id":"2"},{"series_id":"3"}],"unreadSequelIds":["2"],"hasUpdates":true});
        let second = json!({"series_id":"2","similarSeries":[{"series_id":"4"}],"unreadEpisodes":1,"hasUpdates":true});
        assert_eq!(
            history_group_suggestions(&[first, second])["hasUnreadSequels"],
            false
        );
    }
}
