use mio_extensions::{RepositoryInfo, Setting, SettingKind, SourceInfo, Status, repository};
use serde_json::Value;

use crate::settings::{Page, PageGroup, PageRow};

const SECRET: &str = "••••••••";

pub fn source_row(id: usize, source: &SourceInfo, same: bool) -> PageRow {
    let mut sub = format!("v{}", source.version);
    if !same {
        sub.push_str(&format!(" · {}", short_address(&source.repository)));
    }
    if let Some(media) = &source.media {
        sub.push_str(&format!(" · {}", capitalise(media)));
    }
    if !source.languages.is_empty() {
        let languages: Vec<&str> = source
            .languages
            .iter()
            .map(|l| {
                if l.eq_ignore_ascii_case("all") {
                    "All languages"
                } else {
                    l.as_str()
                }
            })
            .collect();
        sub.push_str(&format!(" · {}", languages.join(", ")));
    }
    let (tag, tag_kind) = match &source.status {
        Status::Loading => ("Loading".to_owned(), "normal"),
        Status::Failed(_) => ("Failed".to_owned(), "danger"),
        Status::Unsupported => ("Unsupported".to_owned(), "normal"),
        Status::Ready => match accuracy(source) {
            Some((text, kind)) => (text.to_owned(), kind),
            None => (String::new(), "normal"),
        },
    };
    let ready = source.status == Status::Ready;
    PageRow {
        id,
        icon: "puzzle",
        accent: ready && source.enabled,
        title: source.name.clone(),
        sub,
        tag,
        tag_kind,
        switch: Some(ready && source.enabled),
        locked: !ready,
        ..PageRow::default()
    }
}

pub fn repository_row(id: usize, repo: &RepositoryInfo) -> PageRow {
    let count = match repo.sources {
        1 => "1 extension".to_owned(),
        n => format!("{n} extensions"),
    };
    PageRow {
        id,
        icon: "link",
        title: repo.name.clone(),
        sub: format!("{} · {count}", short_address(&repo.link)),
        action_icon: "trash-2",
        ..PageRow::default()
    }
}

pub fn source_page(source: &SourceInfo) -> Page {
    let ready = source.status == Status::Ready;
    let enabled = PageRow {
        id: 0,
        icon: "power",
        accent: ready && source.enabled,
        title: "Enabled".into(),
        switch: Some(ready && source.enabled),
        locked: !ready,
        ..PageRow::default()
    };
    let settings: Vec<PageRow> = source
        .settings
        .iter()
        .enumerate()
        .map(|(i, setting)| setting_row(i + 1, setting, source.values.get(&setting.key)))
        .collect();
    let mut groups = vec![group("SOURCE", vec![enabled])];
    if !settings.is_empty() {
        groups.push(group("SETTINGS", settings));
    }
    Page {
        groups,
        ..Page::default()
    }
}

pub fn edit_text(setting: &Setting, value: Option<&Value>) -> String {
    if setting.secret {
        return String::new();
    }
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(v @ Value::Number(_)) => number_text(v),
        _ => String::new(),
    }
}

pub fn value_text(setting: &Setting, value: Option<&Value>) -> String {
    match &setting.kind {
        SettingKind::Dropdown(options) => value
            .and_then(Value::as_str)
            .map(|v| label_of(options, v))
            .unwrap_or_default(),
        SettingKind::MultiSelect(options) => value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|v| label_of(options, v))
            .collect::<Vec<_>>()
            .join(", "),
        SettingKind::Text | SettingKind::Number if setting.secret => {
            match value.and_then(Value::as_str) {
                Some(s) if !s.is_empty() => SECRET.to_owned(),
                _ => String::new(),
            }
        }
        SettingKind::Text => edit_text(setting, value),
        SettingKind::Number => value.map(number_text).unwrap_or_default(),
        SettingKind::Toggle => String::new(),
    }
}

pub fn accuracy(source: &SourceInfo) -> Option<(&'static str, &'static str)> {
    match source.accuracy.as_deref()?.to_ascii_lowercase().as_str() {
        "high" => Some(("High accuracy", "ok")),
        "medium" => Some(("Medium accuracy", "normal")),
        "low" => Some(("Low accuracy", "normal")),
        _ => None,
    }
}

pub fn speed(source: &SourceInfo) -> &'static str {
    match source
        .speed
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("fast") => "Fast",
        Some("medium" | "moderate") => "Moderate speed",
        Some("slow") => "Slow",
        _ => "",
    }
}

fn setting_row(id: usize, setting: &Setting, value: Option<&Value>) -> PageRow {
    let row = PageRow {
        id,
        title: setting.label.clone(),
        ..PageRow::default()
    };
    match &setting.kind {
        SettingKind::Toggle => PageRow {
            icon: "toggle-right",
            switch: Some(value.and_then(Value::as_bool).unwrap_or(false)),
            ..row
        },
        SettingKind::Dropdown(_) => PageRow {
            icon: "languages",
            value: value_text(setting, value),
            chevron: true,
            ..row
        },
        SettingKind::MultiSelect(_) => PageRow {
            icon: "list-filter",
            value: value_text(setting, value),
            chevron: true,
            ..row
        },
        SettingKind::Text | SettingKind::Number => PageRow {
            icon: if setting.secret {
                "key-round"
            } else {
                "pencil"
            },
            value: value_text(setting, value),
            trailing_icon: "pencil",
            ..row
        },
    }
}

fn group(title: &str, mut rows: Vec<PageRow>) -> PageGroup {
    let last = rows.len().saturating_sub(1);
    for (i, row) in rows.iter_mut().enumerate() {
        row.divider = i < last;
    }
    PageGroup {
        title: title.to_owned(),
        detail: String::new(),
        switch: None,
        rows,
    }
}

pub fn short_address(link: &str) -> String {
    let address = repository::address(link);
    let name = repository::name(link);
    let host = address.split('/').next().unwrap_or_default();
    let host = if host == "raw.githubusercontent.com" {
        "github.com"
    } else {
        host
    };
    if name == host {
        host.to_owned()
    } else if address.split('/').nth(1) == Some(name.as_str()) {
        format!("{host}/{name}")
    } else {
        format!("{host}/…/{name}")
    }
}

fn label_of(options: &[mio_extensions::SettingOption], value: &str) -> String {
    options
        .iter()
        .find(|o| o.value == value)
        .map_or_else(|| value.to_owned(), |o| o.label.clone())
}

fn number_text(value: &Value) -> String {
    match value.as_f64() {
        Some(n) if n.fract() == 0.0 => format!("{n:.0}"),
        Some(n) => n.to_string(),
        None => value.as_str().unwrap_or_default().to_owned(),
    }
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use mio_extensions::SettingOption;
    use serde_json::json;

    use super::*;

    pub(crate) fn source(id: &str, repo: &str) -> SourceInfo {
        SourceInfo {
            id: id.into(),
            name: id.to_uppercase(),
            version: "1.2.0".into(),
            description: String::new(),
            icon: String::new(),
            kind: "torrent".into(),
            accuracy: Some("high".into()),
            speed: None,
            media: None,
            languages: Vec::new(),
            nsfw: false,
            unregulated: false,
            deprecated: false,
            repository: repo.into(),
            enabled: true,
            status: Status::Ready,
            settings: Vec::new(),
            values: BTreeMap::new(),
        }
    }

    fn setting(key: &str, kind: SettingKind, secret: bool) -> Setting {
        Setting {
            key: key.into(),
            label: key.to_uppercase(),
            description: String::new(),
            kind,
            default: None,
            secret,
            required: false,
            placeholder: String::new(),
        }
    }

    #[test]
    fn a_source_names_its_repository_once_and_then_says_so() {
        let repo = "https://example.org/Hayase-Extensions/raw/branch/main/index.json";
        let mut first = source("nyaa", repo);
        first.media = Some("sub".into());
        first.languages = vec!["US".into()];
        let row = source_row(2, &first, false);
        assert_eq!(row.sub, "v1.2.0 · example.org/Hayase-Extensions · Sub · US");
        assert_eq!((row.tag.as_str(), row.tag_kind), ("High accuracy", "ok"));
        assert_eq!(row.switch, Some(true));
        assert!(row.accent && !row.locked);

        let second = source_row(3, &source("tosho", repo), true);
        assert_eq!(second.sub, "v1.2.0");
    }

    #[test]
    fn addresses_are_shortened_to_the_host_and_the_name() {
        assert_eq!(
            short_address("https://raw.githubusercontent.com/u/shiru-extensions/HEAD/index.json"),
            "github.com/…/shiru-extensions"
        );
        assert_eq!(
            short_address("https://example.org/repo/index.json"),
            "example.org/repo"
        );
        assert_eq!(
            short_address("https://example.org/index.json"),
            "example.org"
        );
        let mut s = source("x", "https://example.org/index.json");
        s.languages = vec!["ALL".into()];
        assert_eq!(
            source_row(0, &s, false).sub,
            "v1.2.0 · example.org · All languages"
        );
    }

    #[test]
    fn a_source_that_did_not_load_shows_its_state_and_a_switch_that_stays_off() {
        for (status, tag, kind) in [
            (Status::Loading, "Loading", "normal"),
            (Status::Failed("no answer".into()), "Failed", "danger"),
            (Status::Unsupported, "Unsupported", "normal"),
        ] {
            let mut s = source("x", "https://example.org/index.json");
            s.status = status;
            let row = source_row(0, &s, false);
            assert_eq!((row.tag.as_str(), row.tag_kind), (tag, kind));
            assert_eq!(row.switch, Some(false));
            assert!(row.locked && !row.accent);
        }
    }

    #[test]
    fn a_repository_counts_its_extensions_and_has_a_trash_button() {
        let repo = RepositoryInfo {
            link: "https://example.org/repo/index.json".into(),
            name: "repo".into(),
            address: "example.org/repo".into(),
            sources: 1,
        };
        let row = repository_row(4, &repo);
        assert_eq!(row.sub, "example.org/repo · 1 extension");
        assert_eq!(row.action_icon, "trash-2");
        let many = RepositoryInfo { sources: 6, ..repo };
        assert_eq!(
            repository_row(4, &many).sub,
            "example.org/repo · 6 extensions"
        );
    }

    #[test]
    fn the_settings_page_lists_the_switch_then_each_setting_in_order() {
        let mut s = source("nyaa", "https://example.org/index.json");
        s.settings = vec![
            setting("key", SettingKind::Text, true),
            setting("raw", SettingKind::Toggle, false),
            setting(
                "lang",
                SettingKind::Dropdown(vec![SettingOption {
                    label: "English".into(),
                    value: "en".into(),
                }]),
                false,
            ),
            setting(
                "types",
                SettingKind::MultiSelect(vec![
                    SettingOption {
                        label: "Sub".into(),
                        value: "sub".into(),
                    },
                    SettingOption {
                        label: "Dual audio".into(),
                        value: "dual".into(),
                    },
                ]),
                false,
            ),
        ];
        s.values.insert("key".into(), json!("abc"));
        s.values.insert("raw".into(), json!(true));
        s.values.insert("lang".into(), json!("en"));
        s.values.insert("types".into(), json!(["sub", "dual"]));

        let page = source_page(&s);
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["SOURCE", "SETTINGS"]);
        let rows: Vec<&PageRow> = page.groups.iter().flat_map(|g| &g.rows).collect();
        assert_eq!(
            rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        assert_eq!(rows[1].value, "••••••••");
        assert_eq!(rows[1].trailing_icon, "pencil");
        assert_eq!(rows[2].switch, Some(true));
        assert_eq!(rows[3].value, "English");
        assert!(rows[3].chevron);
        assert_eq!(rows[4].value, "Sub, Dual audio");
    }

    #[test]
    fn a_source_without_settings_has_only_the_switch_group() {
        let page = source_page(&source("bare", "https://example.org/index.json"));
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].rows.len(), 1);
    }

    #[test]
    fn a_secret_starts_empty_in_the_editor_and_a_number_reads_without_decimals() {
        let key = setting("key", SettingKind::Text, true);
        assert_eq!(edit_text(&key, Some(&json!("abc"))), "");
        assert_eq!(value_text(&key, None), "");
        let count = setting("count", SettingKind::Number, false);
        assert_eq!(value_text(&count, Some(&json!(5.0))), "5");
        assert_eq!(edit_text(&count, Some(&json!(2.5))), "2.5");
    }

    #[test]
    fn speed_and_accuracy_read_the_manifest() {
        let mut s = source("x", "https://example.org/index.json");
        s.speed = Some("moderate".into());
        assert_eq!(speed(&s), "Moderate speed");
        s.speed = Some("slow".into());
        assert_eq!(speed(&s), "Slow");
        s.accuracy = Some("low".into());
        assert_eq!(accuracy(&s), Some(("Low accuracy", "normal")));
        s.accuracy = None;
        assert_eq!(accuracy(&s), None);
    }
}
