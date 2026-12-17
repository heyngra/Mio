use super::items::Item;
use crate::nightlight::{Schedule, hours, hours_text};
use crate::prefs::{COUNTDOWNS, OpenEpisode, Prefs, Smoothing, VOLUME_STEPS, countdown_text};
use crate::tracks::{LANGUAGES, language};
use crate::tune::{BOOSTS, SPEEDS, SubBack, boost_text, speed_text};
use mio_update::feed::Channel;

#[derive(Debug, Clone, PartialEq)]
pub struct Choices {
    pub title: &'static str,
    pub labels: Vec<String>,
    pub current: usize,
}

fn languages(title: &'static str, current: Option<&str>) -> Choices {
    Choices {
        title,
        labels: std::iter::once("File default")
            .chain(LANGUAGES.iter().map(|l| l.name))
            .map(str::to_owned)
            .collect(),
        current: current.and_then(language).map_or(0, |i| i + 1),
    }
}

fn speed_order() -> Vec<usize> {
    let mut order: Vec<usize> = (0..SPEEDS.len()).collect();
    order.sort_by(|a, b| SPEEDS[*a].total_cmp(&SPEEDS[*b]));
    order
}

fn hour_choices(title: &'static str, current: u16) -> Choices {
    Choices {
        title,
        labels: hours().map(hours_text).collect(),
        current: hours().position(|m| m >= current).unwrap_or(0),
    }
}

pub fn choices(item: Item, prefs: &Prefs) -> Option<Choices> {
    Some(match item {
        Item::DefaultSpeed => Choices {
            title: "Default speed",
            labels: speed_order()
                .into_iter()
                .map(|i| speed_text(SPEEDS[i]))
                .collect(),
            current: speed_order()
                .iter()
                .position(|i| *i == prefs.default_speed)
                .unwrap_or(0),
        },
        Item::OpenEpisode => Choices {
            title: "When opening an episode",
            labels: OpenEpisode::ALL
                .iter()
                .map(|o| o.label().to_owned())
                .collect(),
            current: OpenEpisode::ALL
                .iter()
                .position(|o| *o == prefs.open_episode)
                .unwrap_or(0),
        },
        Item::HiddenShows => Choices {
            title: "Show again",
            labels: prefs
                .hidden
                .iter()
                .map(|(_, title)| title.clone())
                .collect(),
            current: 0,
        },
        Item::FrameSync => Choices {
            title: "Frame sync",
            labels: Smoothing::ALL
                .iter()
                .map(|o| o.label().to_owned())
                .collect(),
            current: Smoothing::ALL
                .iter()
                .position(|o| *o == prefs.smoothing)
                .unwrap_or(0),
        },
        Item::Countdown => Choices {
            title: "Up next countdown",
            labels: COUNTDOWNS.iter().map(|c| countdown_text(*c)).collect(),
            current: COUNTDOWNS
                .iter()
                .position(|c| *c == prefs.countdown)
                .unwrap_or(0),
        },
        Item::AudioLanguage => languages("Audio language", prefs.audio_language.as_deref()),
        Item::SubtitleLanguage => {
            languages("Subtitle language", prefs.subtitle_language.as_deref())
        }
        Item::SubBackground => Choices {
            title: "Background",
            labels: SubBack::ALL.iter().map(|b| b.label().to_owned()).collect(),
            current: SubBack::ALL
                .iter()
                .position(|b| *b == prefs.sub_back)
                .unwrap_or(0),
        },
        Item::VolumeStep => Choices {
            title: "Volume step",
            labels: VOLUME_STEPS.iter().map(|s| format!("{s}%")).collect(),
            current: VOLUME_STEPS
                .iter()
                .position(|s| *s == prefs.volume_step)
                .unwrap_or(1),
        },
        Item::NightSchedule => Choices {
            title: "Schedule",
            labels: Schedule::ALL.iter().map(|s| s.label().to_owned()).collect(),
            current: Schedule::ALL
                .iter()
                .position(|s| *s == prefs.night.schedule)
                .unwrap_or(0),
        },
        Item::NightFrom => hour_choices("From", prefs.night.start),
        Item::NightTo => hour_choices("To", prefs.night.end),
        Item::VolumeBoost => Choices {
            title: "Volume boost",
            labels: BOOSTS.map(boost_text).to_vec(),
            current: BOOSTS.iter().position(|b| *b >= prefs.boost).unwrap_or(0),
        },
        Item::UpdateChannel => Choices {
            title: "Update channel",
            labels: Channel::ALL.iter().map(|c| c.label().to_owned()).collect(),
            current: Channel::ALL
                .iter()
                .position(|c| *c == prefs.update_channel)
                .unwrap_or(0),
        },
        Item::ScrollOrientation => Choices {
            title: "Scroll orientation",
            labels: vec!["Natural".into(), "Traditional".into()],
            current: usize::from(!prefs.natural_scroll),
        },
        _ => return None,
    })
}

pub fn choose(item: Item, index: usize, prefs: &mut Prefs) {
    let code = index
        .checked_sub(1)
        .and_then(|i| LANGUAGES.get(i))
        .map(|l| l.codes[0].to_owned());
    match item {
        Item::DefaultSpeed => {
            if let Some(i) = speed_order().get(index) {
                prefs.default_speed = *i;
            }
        }
        Item::OpenEpisode => {
            if let Some(o) = OpenEpisode::ALL.get(index) {
                prefs.open_episode = *o;
            }
        }
        Item::HiddenShows => {
            if index < prefs.hidden.len() {
                prefs.hidden.remove(index);
            }
        }
        Item::FrameSync => {
            if let Some(o) = Smoothing::ALL.get(index) {
                prefs.smoothing = *o;
            }
        }
        Item::Countdown => {
            if let Some(c) = COUNTDOWNS.get(index) {
                prefs.countdown = *c;
            }
        }
        Item::AudioLanguage => prefs.audio_language = code,
        Item::SubtitleLanguage => prefs.subtitle_language = code,
        Item::SubBackground => {
            if let Some(b) = SubBack::ALL.get(index) {
                prefs.sub_back = *b;
            }
        }
        Item::VolumeStep => {
            if let Some(s) = VOLUME_STEPS.get(index) {
                prefs.volume_step = *s;
            }
        }
        Item::VolumeBoost => {
            if let Some(b) = BOOSTS.get(index) {
                prefs.boost = *b;
            }
        }
        Item::NightSchedule => {
            if let Some(s) = Schedule::ALL.get(index) {
                prefs.night.schedule = *s;
            }
        }
        Item::NightFrom => {
            if let Some(m) = hours().nth(index) {
                prefs.night.start = m;
            }
        }
        Item::NightTo => {
            if let Some(m) = hours().nth(index) {
                prefs.night.end = m;
            }
        }
        Item::UpdateChannel => {
            if let Some(c) = Channel::ALL.get(index) {
                prefs.update_channel = *c;
            }
        }
        Item::ScrollOrientation => {
            if index < 2 {
                prefs.natural_scroll = index == 0;
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_lands_on_the_row_it_was_offered_for() {
        let mut prefs = Prefs::default();
        for item in [
            Item::DefaultSpeed,
            Item::OpenEpisode,
            Item::FrameSync,
            Item::Countdown,
            Item::AudioLanguage,
            Item::SubtitleLanguage,
            Item::SubBackground,
            Item::VolumeStep,
            Item::VolumeBoost,
            Item::NightSchedule,
            Item::NightFrom,
            Item::NightTo,
            Item::UpdateChannel,
            Item::ScrollOrientation,
        ] {
            let offered = choices(item, &prefs).unwrap();
            let last = offered.labels.len() - 1;
            choose(item, last, &mut prefs);
            assert_eq!(choices(item, &prefs).unwrap().current, last, "{item:?}");
        }
        assert_eq!(prefs.open_episode, OpenEpisode::Start);
        assert_eq!(prefs.smoothing, Smoothing::Smooth);
        assert_eq!(prefs.countdown, None);
        assert_eq!(prefs.subtitle_language.as_deref(), Some("tr"));
        assert_eq!((prefs.volume_step, prefs.boost), (10, 300));
        assert_eq!(prefs.update_channel, Channel::Beta);
    }

    #[test]
    fn languages_start_with_the_file_default() {
        let mut prefs = Prefs::default();
        let offered = choices(Item::AudioLanguage, &prefs).unwrap();
        assert_eq!(offered.labels[0], "File default");
        assert_eq!(offered.current, 0);
        let japanese = offered.labels.iter().position(|l| l == "Japanese").unwrap();
        choose(Item::AudioLanguage, japanese, &mut prefs);
        assert_eq!(prefs.audio_language.as_deref(), Some("ja"));
        choose(Item::AudioLanguage, 0, &mut prefs);
        assert_eq!(prefs.audio_language, None);
    }

    #[test]
    fn speeds_are_offered_slowest_first() {
        let mut prefs = Prefs::default();
        let offered = choices(Item::DefaultSpeed, &prefs).unwrap();
        assert_eq!(
            offered.labels,
            ["0.5×", "0.75×", "1×", "1.25×", "1.5×", "2×"]
        );
        assert_eq!(offered.current, 2);
        choose(Item::DefaultSpeed, 0, &mut prefs);
        assert_eq!(SPEEDS[prefs.default_speed], 0.5);
    }

    #[test]
    fn switches_and_actions_offer_no_list() {
        assert_eq!(choices(Item::AutoSkip, &Prefs::default()), None);
    }
}
