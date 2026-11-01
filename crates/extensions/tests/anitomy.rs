use mio_extensions::anitomy;
use serde_json::Value;

fn script_name(key: &str) -> &str {
    match key {
        "title" => "anime_title",
        "episode" => "episode_number",
        "episode_alt" => "episode_number_alt",
        "season" => "anime_season",
        "year" => "anime_year",
        "type" => "anime_type",
        "volume" => "volume_number",
        other => other,
    }
}

fn same(expected: &Value, got: Option<&Value>) -> bool {
    let Some(got) = got else { return false };
    let norm = |v: &Value| -> Vec<String> {
        match v {
            Value::Array(items) => items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_lowercase))
                .collect(),
            Value::String(s) => vec![s.to_lowercase()],
            _ => vec![],
        }
    };
    norm(expected) == norm(got)
}

#[test]
fn anitomy_cases() {
    let cases: Vec<Value> =
        serde_json::from_slice(include_bytes!("fixtures/anitomy-cases.json")).unwrap();
    let verbose = std::env::var_os("ANITOMY_VERBOSE").is_some();
    let (mut whole, mut title_ok, mut episode_ok, mut episode_total) = (0, 0, 0, 0);
    let mut per_field: std::collections::BTreeMap<String, (u32, u32)> = Default::default();
    for case in &cases {
        let input = case["input"].as_str().unwrap();
        let got = anitomy::parse(input);
        let mut all = true;
        for (key, expected) in case["output"].as_object().unwrap() {
            let name = script_name(key);
            let ok = same(expected, got.get(name));
            let entry = per_field.entry(name.to_string()).or_default();
            entry.1 += 1;
            if ok {
                entry.0 += 1;
            } else {
                all = false;
                if verbose {
                    eprintln!(
                        "MISS {name}: want {expected} got {} <- {input}",
                        got.get(name).unwrap_or(&Value::Null)
                    );
                }
            }
        }
        whole += all as u32;
        title_ok += same(&case["output"]["title"], got.get("anime_title")) as u32;
        if case["output"].get("episode").is_some() {
            episode_total += 1;
            episode_ok += same(&case["output"]["episode"], got.get("episode_number")) as u32;
        }
    }
    for (field, (ok, total)) in &per_field {
        eprintln!("{field:<20} {ok}/{total}");
    }
    eprintln!(
        "whole cases {whole}/{}; anime_title {title_ok}/{}; episode_number {episode_ok}/{episode_total}",
        cases.len(),
        cases.len()
    );
    assert!(title_ok >= 155, "anime_title {title_ok}/251");
    assert!(
        episode_ok >= 140,
        "episode_number {episode_ok}/{episode_total}"
    );
}
