use crate::matching::{normalize, similarity};
use crate::model::Show;

const RELATIONS: &[&str] = &[
    "SIDE_STORY",
    "SPIN_OFF",
    "SUMMARY",
    "ALTERNATIVE",
    "OTHER",
    "COMPILATION",
];
const NUMBER: u32 = 3;
const TITLE: u32 = 3;
const DESCRIPTION: u32 = 2;
const FORMAT: u32 = 1;
const NAME_FIT: f32 = 0.85;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Special<'a> {
    pub label: &'a str,
    pub number: Option<u32>,
    pub half: Option<&'a str>,
    pub name: Option<&'a str>,
}

pub fn holds_specials(relation: &str) -> bool {
    RELATIONS.contains(&relation)
}

pub fn place(special: &Special, entries: &[(&str, &Show)]) -> Option<(i64, u32)> {
    let mut scored: Vec<(u32, i64, u32)> = entries
        .iter()
        .filter_map(|&(relation, show)| {
            let number = entry_number(special, show)?;
            Some((score(special, relation, show)?, show.id, number))
        })
        .collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    let &(best, id, number) = scored.first()?;
    let runner_up = scored.get(1).map_or(0, |s| s.0);
    (best >= FORMAT && best > runner_up).then_some((id, number))
}

fn entry_number(special: &Special, show: &Show) -> Option<u32> {
    match (special.half, special.number, show.episodes) {
        (Some(_), _, Some(1)) | (None, None, Some(1)) => Some(1),
        (Some(_), _, _) | (None, None, _) => None,
        (None, Some(n), Some(total)) if n > total => None,
        (None, Some(n), _) => Some(n),
    }
}

fn titles(show: &Show) -> impl Iterator<Item = &str> {
    [&show.romaji, &show.english, &show.native]
        .into_iter()
        .chain(&show.synonyms)
        .map(String::as_str)
        .filter(|t| !t.is_empty())
}

fn score(special: &Special, relation: &str, show: &Show) -> Option<u32> {
    let mut score = 0;
    if let Some(half) = special.half {
        let named: Vec<String> = titles(show).flat_map(halves).collect();
        if named.iter().any(|n| n == half) {
            score += NUMBER;
        } else if !named.is_empty() {
            return None;
        }
    }
    if let Some(name) = special.name.map(normalize).filter(|n| n.contains(' ')) {
        if titles(show).any(|t| fits(&name, &normalize(t))) {
            score += TITLE;
        } else if within(&name, &normalize(&show.description)) {
            score += DESCRIPTION;
        }
    }
    if format_fits(special.label, relation, show) {
        score += FORMAT;
    }
    Some(score)
}

fn fits(name: &str, title: &str) -> bool {
    within(name, title) || similarity(name, title) >= NAME_FIT
}

fn within(name: &str, text: &str) -> bool {
    format!(" {text} ").contains(&format!(" {name} "))
}

fn format_fits(label: &str, relation: &str, show: &Show) -> bool {
    match label {
        "OVA" | "OAD" => show.format == "OVA",
        "ONA" => show.format == "ONA",
        "SP" | "SPECIAL" => show.format == "SPECIAL",
        "RECAP" => relation == "SUMMARY",
        _ => false,
    }
}

fn halves(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() || (i > 0 && chars[i - 1].is_ascii_digit()) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if chars.get(i) == Some(&'.') && chars.get(i + 1) == Some(&'5') {
            let next = chars.get(i + 2);
            if next.is_none_or(|c| !c.is_ascii_digit()) {
                let whole: String = chars[start..i].iter().collect();
                let whole = whole.trim_start_matches('0');
                found.push(format!("{}.5", if whole.is_empty() { "0" } else { whole }));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, titles: &[&str], format: &str, episodes: u32, description: &str) -> Show {
        let mut titles = titles.iter().map(|t| t.to_string());
        Show {
            id,
            romaji: titles.next().unwrap_or_default(),
            english: titles.next().unwrap_or_default(),
            synonyms: titles.collect(),
            format: format.to_string(),
            episodes: Some(episodes),
            description: description.to_string(),
            ..Show::default()
        }
    }

    fn link_click() -> Vec<(&'static str, Show)> {
        vec![
            (
                "SIDE_STORY",
                entry(
                    136145,
                    &[
                        "Shiguang Dailiren Special",
                        "LINK CLICK Episode 5.5",
                        "Shiguang Dailiren Episode 5.5",
                        "LINK CLICK: Marrying by Contesting",
                    ],
                    "ONA",
                    1,
                    "Extra episode of Shiguang Dailiren, taking place between episode 5 and 6.",
                ),
            ),
            (
                "SIDE_STORY",
                entry(
                    138260,
                    &[
                        "Shiguang Dailiren: Xiaoyao Sanren De Weituo",
                        "Link Click: Troubles of Ordinary People",
                        "LINK CLICK Special",
                    ],
                    "ONA",
                    1,
                    "Chibi-style special episode of Shiguang Dailiren.",
                ),
            ),
            (
                "SIDE_STORY",
                entry(
                    140175,
                    &["Shiguang Dailiren: Xiao Juchang", "LINK CLICK (Shorts)"],
                    "ONA",
                    18,
                    "",
                ),
            ),
        ]
    }

    fn yamada() -> Vec<(&'static str, Show)> {
        vec![
            (
                "ALTERNATIVE",
                entry(
                    20359,
                    &["Yamada-kun to 7-nin no Majo (ONA)", "", "Yamajo"],
                    "ONA",
                    1,
                    "Shiraishi Urara is the top student in her school.",
                ),
            ),
            (
                "SPIN_OFF",
                entry(
                    21208,
                    &[
                        "Yankee-kun na Yamada-kun to Megane-chan to Majo",
                        "",
                        "The Delinquent Yamada-kun Glasses Girl and a Witch",
                    ],
                    "SPECIAL",
                    1,
                    "Bundled with the first Blu-ray Disc box set.",
                ),
            ),
            (
                "SIDE_STORY",
                entry(
                    20740,
                    &[
                        "Yamada-kun to 7-nin no Majo (OVA)",
                        "Yamada and the Seven Witches (OVA)",
                        "Yamajo OVA",
                    ],
                    "OVA",
                    2,
                    "Ryuu Yamada is a second-year student at Suzaku High.",
                ),
            ),
        ]
    }

    fn placed(special: Special, entries: &[(&str, Show)]) -> Option<(i64, u32)> {
        let entries: Vec<(&str, &Show)> = entries.iter().map(|(r, s)| (*r, s)).collect();
        place(&special, &entries)
    }

    #[test]
    fn a_half_episode_takes_the_entry_that_names_its_number() {
        let file = Special {
            label: "SPECIAL",
            half: Some("5.5"),
            name: Some("Marrying by Contesting"),
            ..Special::default()
        };
        assert_eq!(placed(file, &link_click()), Some((136145, 1)));
        let unnamed = Special { name: None, ..file };
        assert_eq!(placed(unnamed, &link_click()), Some((136145, 1)));
    }

    #[test]
    fn a_half_episode_no_entry_names_stays_with_the_show() {
        let file = Special {
            label: "SPECIAL",
            half: Some("7.5"),
            ..Special::default()
        };
        assert_eq!(placed(file, &link_click()), None);
    }

    #[test]
    fn ovas_take_the_only_ova_entry_that_has_room_for_them() {
        let ova = |number| Special {
            label: "OVA",
            number: Some(number),
            name: Some("Mou Hitotsu no Suzaku-sai"),
            ..Special::default()
        };
        assert_eq!(placed(ova(1), &yamada()), Some((20740, 1)));
        assert_eq!(placed(ova(2), &yamada()), Some((20740, 2)));
        assert_eq!(placed(ova(3), &yamada()), None);
    }

    #[test]
    fn a_special_named_like_an_entry_takes_it() {
        let file = Special {
            label: "SP",
            name: Some("Yankee-kun na Yamada-kun to Megane-chan to Majo"),
            ..Special::default()
        };
        assert_eq!(placed(file, &yamada()), Some((21208, 1)));
    }

    #[test]
    fn a_special_with_nothing_to_tell_it_apart_is_not_placed() {
        let file = Special {
            label: "SPECIAL",
            ..Special::default()
        };
        assert_eq!(placed(file, &link_click()), None);
        let extra = Special {
            label: "EXTRA",
            number: Some(1),
            ..Special::default()
        };
        assert_eq!(placed(extra, &yamada()), None);
    }

    #[test]
    fn halves_are_found_in_titles() {
        assert_eq!(halves("LINK CLICK Episode 5.5"), ["5.5"]);
        assert_eq!(halves("Show 05.5 and 12.5"), ["5.5", "12.5"]);
        assert!(halves("Show 5.51 or 2.0").is_empty());
    }
}
