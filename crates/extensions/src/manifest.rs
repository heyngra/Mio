use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SettingKind {
    Text,
    Number,
    Toggle,
    Dropdown(Vec<SettingOption>),
    MultiSelect(Vec<SettingOption>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingOption {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    pub key: String,
    pub label: String,
    pub description: String,
    pub kind: SettingKind,
    pub default: Option<Value>,
    pub secret: bool,
    pub required: bool,
    pub placeholder: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceConfig {
    pub id: String,
    pub name: String,
    pub version: String,
    pub main: Vec<String>,
    pub update: Vec<String>,
    pub kind: String,
    pub accuracy: Option<String>,
    pub speed: Option<String>,
    pub media: Option<String>,
    pub languages: Vec<String>,
    pub nsfw: bool,
    pub unregulated: bool,
    pub deprecated: bool,
    pub icon: String,
    pub description: String,
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub hosts: Vec<String>,
}

impl SourceConfig {
    pub fn supported(&self) -> bool {
        self.kind == "torrent"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Index {
    Sources(Vec<SourceConfig>),
    Repositories(Vec<Vec<String>>),
    Mixed(Vec<SourceConfig>, Vec<Vec<String>>),
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => vec![],
    }
}

fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn flag(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

fn options(value: Option<&Value>) -> Vec<SettingOption> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| match o {
            Value::String(s) => Some(SettingOption {
                label: s.clone(),
                value: s.clone(),
            }),
            Value::Object(m) => {
                let value = m.get("value").map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string())
                })?;
                let label = m
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| value.clone());
                Some(SettingOption { label, value })
            }
            _ => None,
        })
        .collect()
}

fn shiru_settings(list: &[Value]) -> Vec<Setting> {
    list.iter()
        .filter_map(|s| {
            let m = s.as_object()?;
            let key = m.get("key")?.as_str()?.to_string();
            let kind = match m.get("type")?.as_str()? {
                "text" => SettingKind::Text,
                "number" => SettingKind::Number,
                "toggle" => SettingKind::Toggle,
                "dropdown" => SettingKind::Dropdown(options(m.get("options"))),
                "multiselect" => SettingKind::MultiSelect(options(m.get("options"))),
                _ => return None,
            };
            Some(Setting {
                label: m
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(&key)
                    .to_string(),
                description: text(m.get("description")),
                default: m.get("default").cloned(),
                secret: flag(m.get("secret")),
                required: flag(m.get("required")),
                placeholder: text(m.get("placeholder")),
                key,
                kind,
            })
        })
        .collect()
}

fn hayase_settings(map: &Map<String, Value>) -> Vec<Setting> {
    map.iter()
        .filter_map(|(key, s)| {
            let m = s.as_object()?;
            let kind = match m.get("type")?.as_str()? {
                "string" => SettingKind::Text,
                "number" => SettingKind::Number,
                "boolean" => SettingKind::Toggle,
                _ => return None,
            };
            Some(Setting {
                key: key.clone(),
                label: key.clone(),
                description: text(m.get("description")),
                default: m.get("default").cloned(),
                secret: flag(m.get("secret")),
                required: false,
                placeholder: String::new(),
                kind,
            })
        })
        .collect()
}

fn parse_source(m: &Map<String, Value>) -> Option<SourceConfig> {
    let id = m.get("id")?.as_str()?.trim().to_string();
    let name = text(m.get("name"));
    let version = text(m.get("version"));
    if id.is_empty() || name.is_empty() || version.is_empty() {
        return None;
    }
    let mut main = strings(m.get("main"));
    if main.is_empty() {
        main = strings(m.get("code"));
    }
    let settings = match (m.get("settings"), m.get("options")) {
        (Some(Value::Array(list)), _) => shiru_settings(list),
        (_, Some(Value::Object(map))) => hayase_settings(map),
        _ => vec![],
    };
    Some(SourceConfig {
        id,
        name,
        version,
        main,
        update: strings(m.get("update")),
        kind: m
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("torrent")
            .to_string(),
        accuracy: m
            .get("accuracy")
            .and_then(Value::as_str)
            .map(str::to_string),
        speed: m.get("speed").and_then(Value::as_str).map(str::to_string),
        media: m
            .get("media")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        languages: strings(m.get("languages")),
        nsfw: flag(m.get("nsfw")),
        unregulated: flag(m.get("unregulated")),
        deprecated: flag(m.get("deprecated")),
        icon: text(m.get("icon")),
        description: text(m.get("description")),
        settings,
        hosts: strings(m.get("hosts")),
    })
}

pub fn parse_index(bytes: &str) -> anyhow::Result<Index> {
    let value: Value =
        serde_json::from_str(bytes).map_err(|e| anyhow::anyhow!("index.json is not JSON: {e}"))?;
    let entries = match value {
        Value::Array(list) => list,
        Value::Object(_) => vec![value],
        _ => anyhow::bail!("index.json is neither an array nor an object"),
    };
    let (mut sources, mut repositories) = (Vec::new(), Vec::new());
    for (at, entry) in entries.iter().enumerate() {
        let Some(m) = entry.as_object() else {
            anyhow::bail!("index.json entry {} is not an object", at + 1);
        };
        if m.contains_key("id") {
            if let Some(source) = parse_source(m) {
                sources.push(source);
            } else {
                anyhow::bail!(
                    "index.json entry {} is missing an ID, name or version",
                    at + 1
                );
            }
        } else {
            let pointers = strings(m.get("main"));
            if !pointers.is_empty() {
                repositories.push(pointers);
            } else if m.contains_key("main") {
                anyhow::bail!("index.json entry {} has no valid linked index", at + 1);
            }
        }
    }
    if sources.is_empty() && repositories.is_empty() {
        anyhow::bail!("index.json has no sources");
    }
    Ok(match (sources.is_empty(), repositories.is_empty()) {
        (_, true) => Index::Sources(sources),
        (true, _) => Index::Repositories(repositories),
        _ => Index::Mixed(sources, repositories),
    })
}

pub fn effective_settings(
    config: &SourceConfig,
    stored: &BTreeMap<String, Value>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for setting in &config.settings {
        let value =
            stored
                .get(&setting.key)
                .cloned()
                .or_else(|| match (&setting.default, &setting.kind) {
                    (Some(d), _) => Some(d.clone()),
                    (None, SettingKind::Toggle) => Some(Value::Bool(false)),
                    _ => None,
                });
        if let Some(value) = value {
            out.insert(setting.key.clone(), value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shiru_source_with_settings() {
        let json = r#"[{"id":"alpha","name":"Source A","version":"0.0.3","main":"sources/search","update":"gh:u/r/extensions","type":"torrent",
            "speed":"slow","accuracy":"medium","settings":[
              {"type":"text","key":"apiKey","label":"API Key","secret":true,"required":true},
              {"type":"toggle","key":"strict","label":"Strict"},
              {"type":"dropdown","key":"d","label":"D","options":[{"label":"A","value":"a"}],"default":"a"},
              {"type":"multiselect","key":"m","label":"M","options":[{"label":"X","value":"x"}],"default":["x"]}]}]"#;
        let Index::Sources(list) = parse_index(json).unwrap() else {
            panic!("sources")
        };
        let s = &list[0];
        assert_eq!(s.main, ["sources/search"]);
        assert_eq!(s.update, ["gh:u/r/extensions"]);
        assert!(s.supported());
        assert_eq!(s.settings.len(), 4);
        assert!(s.settings[0].secret && s.settings[0].required);
        let stored = BTreeMap::new();
        let effective = effective_settings(s, &stored);
        assert_eq!(effective["strict"], Value::Bool(false));
        assert_eq!(effective["d"], "a");
        assert!(!effective.contains_key("apiKey"));
    }

    #[test]
    fn hayase_source_uses_code_and_options() {
        let json = r#"[{"id":"h","name":"H","version":"1","type":"torrent","code":["https://a/x.js","https://b/x.js"],
            "update":"https://a/index.json","media":"sub","languages":["US"],"options":{"quality":{"type":"string","description":"q","default":"1080"},"strict":{"type":"boolean","description":"s","default":true}}}]"#;
        let Index::Sources(list) = parse_index(json).unwrap() else {
            panic!("sources")
        };
        assert_eq!(list[0].main, ["https://a/x.js", "https://b/x.js"]);
        assert_eq!(list[0].media.as_deref(), Some("sub"));
        assert_eq!(list[0].languages, ["US"]);
        assert_eq!(list[0].settings.len(), 2);
        let effective = effective_settings(&list[0], &BTreeMap::new());
        assert_eq!(effective["quality"], "1080");
        assert_eq!(effective["strict"], true);
    }

    #[test]
    fn repository_of_pointers_and_unsupported_types() {
        let json = r#"[{"main":"gh:u/r/one"},{"main":["https://x/two","https://y/two"]}]"#;
        assert_eq!(
            parse_index(json).unwrap(),
            Index::Repositories(vec![
                vec!["gh:u/r/one".into()],
                vec!["https://x/two".into(), "https://y/two".into()]
            ])
        );
        let nzb = r#"[{"id":"n","name":"N","version":"1","type":"nzb","code":"x"}]"#;
        let Index::Sources(list) = parse_index(nzb).unwrap() else {
            panic!("sources")
        };
        assert!(!list[0].supported());
        assert!(parse_index("[]").is_err());
        assert!(parse_index("nope").is_err());
    }
}
