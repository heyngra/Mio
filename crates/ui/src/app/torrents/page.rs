use super::super::App;
use super::Current;
use super::Target;
use super::focus::{self, ADD, Layout, PAUSE, SEARCH, STOP, Spot, WATCH};
use super::screen::{ago, buffered_text, chart_line, speed_text};
use super::stream::{episode_number, file_name};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};
use crate::{Browse, HistoryData, TorrentEpisodeData};
use mio_anilist::{ArtKind, Show};
use mio_core::batch::Wanted;
use mio_core::media::MediaKey;
use mio_core::parse::parse_filename;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_store::torrent_history::Entry;
use mio_torrent::State;
use mio_torrent::stats::{MAP_AHEAD, MAP_BEHIND, MAP_PLAYHEAD};
use mio_util::fmt::human_size;
use mio_util::time::unix_now;
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

const SEEN_BEFORE: usize = 4;
const SEEN_AFTER: usize = 24;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct EpisodeRow {
    pub file: usize,
    pub size: u64,
    pub key: MediaKey,
    pub show: i64,
    pub season: Option<u32>,
    pub number: Option<u32>,
    pub path: String,
}

#[derive(Default)]
struct Seen {
    watched: bool,
    left: String,
    part: f32,
}

pub(super) fn episode_shift(current: Option<u32>, target: Option<&Target>) -> u32 {
    match (current, target) {
        (Some(n), Some(t)) => n.saturating_sub(t.wanted.episode),
        _ => 0,
    }
}

pub(super) fn codec(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if has(&["hevc", "x265", "h265", "h.265"]) {
        Some("HEVC")
    } else if has(&["av1"]) {
        Some("AV1")
    } else if has(&["x264", "h264", "h.264", "avc"]) {
        Some("H.264")
    } else {
        None
    }
}

fn head_of(pieces: &[i32]) -> Option<f32> {
    let first = pieces.iter().position(|p| *p == 2)?;
    let last = pieces.iter().rposition(|p| *p == 2)?;
    Some((first + last + 1) as f32 / 2.0 / pieces.len() as f32)
}

fn in_view(index: usize, first: usize) -> bool {
    (first.saturating_sub(SEEN_BEFORE)..first + SEEN_AFTER).contains(&index)
}

fn recent_line(episode: Option<u32>, seen: &Seen) -> String {
    let state = if seen.watched {
        "watched"
    } else {
        seen.left.as_str()
    };
    match (episode, state) {
        (Some(n), "") => format!("Episode {n}"),
        (Some(n), state) => format!("Episode {n}, {state}"),
        (None, "watched") => "Watched".into(),
        (None, state) => state.into(),
    }
}

fn recent_detail(entry: &Entry, now: i64) -> String {
    let release = if entry.release.is_empty() && entry.show == 0 {
        &entry.title
    } else {
        &entry.release
    };
    let mut parts: Vec<String> = Vec::new();
    parts.extend(parse_filename(release).group.filter(|g| !g.is_empty()));
    if entry.videos > 1 {
        let batch = if parts.is_empty() { "Batch" } else { "batch" };
        parts.push(format!("{batch} of {}", entry.videos));
    }
    parts.push(human_size(entry.size));
    parts.push(ago(entry.date, now).to_lowercase());
    parts.join(", ")
}

impl App {
    fn seen(&self, key: &MediaKey) -> Seen {
        let listed = key
            .parse_al()
            .is_some_and(|(show, n)| self.episode_watched(show, n));
        let record = self.store.watch(key).ok().flatten();
        let progress = record.map(|r| Progress {
            position: r.position,
            duration: r.duration,
        });
        match (classify(progress), progress) {
            (ResumeState::InProgress { position }, Some(p)) => Seen {
                watched: false,
                left: crate::fmt::left(p.duration - position),
                part: (position / p.duration) as f32,
            },
            (ResumeState::Watched, _) => Seen {
                watched: true,
                part: -1.0,
                ..Seen::default()
            },
            _ => Seen {
                watched: listed,
                part: -1.0,
                ..Seen::default()
            },
        }
    }

    fn still_or_cover(&self, show: Option<&Show>, episode: Option<u32>) -> Image {
        let Some(show) = show else {
            return Image::default();
        };
        let still = episode
            .and_then(|n| show.episode(n))
            .map(|e| e.image.as_str())
            .filter(|url| !url.is_empty());
        let image = &self.meta.data;
        match still {
            Some(url) => image.image(url, ArtKind::Still),
            None if !show.banner.is_empty() => image.image(&show.banner, ArtKind::Banner),
            None => image.image(&show.cover, ArtKind::Cover),
        }
    }

    fn torrent_show(&self, current: &Current) -> Option<&Show> {
        if current.show != 0 {
            return self.meta.data.full(current.show);
        }
        self.meta
            .data
            .file_show(&current.title)
            .or_else(|| self.meta.data.file_show(&current.file_name))
    }

    pub(super) fn episode_rows_of(&self, current: &Current) -> Vec<EpisodeRow> {
        let playing = parse_filename(&current.file_name);
        let shift = episode_shift(
            playing.episode.as_ref().map(|e| e.number),
            current.target.as_ref(),
        );
        let mut rows: Vec<EpisodeRow> = current
            .files
            .iter()
            .map(|f| {
                let name = parse_filename(file_name(&f.path));
                let number = name.episode.as_ref().map(|e| e.number);
                let same_season = name.season == playing.season;
                let (key, show) = match (&current.target, number) {
                    _ if f.index == current.file_index => (current.key.clone(), current.show),
                    (Some(t), Some(n)) if same_season && n > shift => {
                        (MediaKey::al(t.show, n - shift), t.show)
                    }
                    _ => self.stream_key(&current.info_hash, &f.path, f.index, None),
                };
                EpisodeRow {
                    file: f.index,
                    size: f.size,
                    number: key.parse_al().map(|(_, n)| n).or(number),
                    key,
                    show,
                    season: name.season,
                    path: f.path.clone(),
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            (a.season, a.number.unwrap_or(u32::MAX), &a.path).cmp(&(
                b.season,
                b.number.unwrap_or(u32::MAX),
                &b.path,
            ))
        });
        rows
    }

    fn episode_data(&self, current: &Current, rows: &[EpisodeRow]) -> Vec<TorrentEpisodeData> {
        let next = self.stream_header(current).1;
        rows.iter()
            .enumerate()
            .map(|(i, row)| {
                let on = row.file == current.file_index;
                let show = (row.show != 0)
                    .then(|| self.meta.data.by_id(row.show))
                    .flatten();
                let name = row
                    .number
                    .and_then(|n| show?.episode(n))
                    .map(|e| e.title.trim())
                    .filter(|t| !t.is_empty());
                let title = match (name, row.number) {
                    (Some(name), _) => name.to_owned(),
                    (None, Some(n)) if row.show != 0 => format!("Episode {n}"),
                    _ => file_name(&row.path).to_owned(),
                };
                let seen = self.seen(&row.key);
                let tag = if !seen.left.is_empty() {
                    seen.left.clone()
                } else if next == Some(row.file) {
                    "Up next".into()
                } else {
                    String::new()
                };
                TorrentEpisodeData {
                    number: row
                        .number
                        .map_or_else(SharedString::new, |n| n.to_string().into()),
                    title: title.into(),
                    thumb: if in_view(i, self.torrents.episodes_seen) {
                        self.still_or_cover(show, row.number)
                    } else {
                        Image::default()
                    },
                    size: human_size(row.size).into(),
                    tag: tag.into(),
                    progress: seen.part,
                    watched: seen.watched && !on,
                    current: on,
                }
            })
            .collect()
    }

    fn recent_entries(&self) -> impl Iterator<Item = &Entry> {
        let open = self.torrents.current.as_ref().map(|c| c.info_hash.as_str());
        self.torrents
            .history
            .iter()
            .filter(move |e| Some(e.hash.as_str()) != open)
    }

    fn recent_data(&self) -> Vec<HistoryData> {
        let now = unix_now();
        self.recent_entries()
            .enumerate()
            .map(|(i, entry)| {
                let key = MediaKey(entry.episode.clone());
                let visible = in_view(i, self.torrents.history_seen);
                let show = match entry.show {
                    0 => None,
                    id if visible => self.meta.data.full(id),
                    id => self.meta.data.by_id(id),
                };
                let number = key.parse_al().map(|(_, n)| n);
                let seen = self.seen(&key);
                let named = number.filter(|_| !show.is_some_and(Show::is_movie));
                HistoryData {
                    title: show
                        .map_or(entry.title.as_str(), |s| s.title())
                        .to_owned()
                        .into(),
                    meta: recent_line(named, &seen).into(),
                    detail: recent_detail(entry, now).into(),
                    thumb: if visible {
                        self.still_or_cover(show, number)
                    } else {
                        Image::default()
                    },
                    progress: seen.part,
                }
            })
            .collect()
    }

    pub(super) fn torrent_state_label(&self) -> (&'static str, &'static str) {
        let watching = self.torrent_playing() && !self.parked();
        let stats = &self.torrents.stats;
        match stats.state {
            State::Paused => ("Paused", "pause"),
            State::Connecting => ("Connecting", "loader"),
            State::Buffering if watching => ("Buffering", "loader"),
            State::Downloading if watching && !self.live.state.paused => ("Playing", "play"),
            _ if stats.down_bps > 0 => ("Downloading", "arrow-down"),
            State::Buffering => ("Buffering", "loader"),
            _ => ("Ready", "circle-check"),
        }
    }

    pub(crate) fn sync_torrents(&mut self) {
        self.torrent_history_load();
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        crate::models::sync(b.get_torrent_history(), self.recent_data(), |m| {
            b.set_torrent_history(m)
        });
        let (chip, chip_on) = mio_ui_state::vpn::torrent_chip(&self.vpn.profiles, self.vpn_route());
        b.set_torrent_vpn(chip.into());
        b.set_torrent_vpn_on(chip_on);
        let current = self.torrents.current.clone();
        let rows = current
            .as_ref()
            .filter(|c| c.files.len() > 1)
            .map(|c| self.episode_rows_of(c))
            .unwrap_or_default();
        let episodes = current
            .as_ref()
            .map(|c| self.episode_data(c, &rows))
            .unwrap_or_default();
        let watched = episodes.iter().filter(|e| e.watched).count();
        b.set_torrent_episodes_title(crate::fmt::count(rows.len(), "episode").into());
        b.set_torrent_episodes_note(
            if watched > 0 {
                format!("{watched} watched")
            } else {
                String::new()
            }
            .into(),
        );
        if let Some(at) = episodes.iter().position(|e| e.current) {
            b.set_torrent_episode_at(at as i32);
        }
        crate::models::sync(b.get_torrent_episodes(), episodes, |m| {
            b.set_torrent_episodes(m)
        });
        self.torrents.rows = rows;
        self.torrents.stop = self.torrent_layout().settle(self.torrents.stop);
        b.set_torrent_focused(self.torrents.stop);
        b.set_torrent_active(current.is_some());
        let Some(current) = current else {
            self.torrents.set_pieces(&b, &[]);
            return;
        };
        let show = self.torrent_show(&current);
        let number = current
            .key
            .parse_al()
            .map(|(_, n)| n)
            .or_else(|| episode_number(&current.file_name));
        let title = match (show, &current.target) {
            (Some(show), _) => show.title().to_owned(),
            (None, Some(target)) => target.title.clone(),
            (None, None) => current.title.clone(),
        };
        let episode = match number {
            Some(_) if show.is_some_and(Show::is_movie) => String::new(),
            Some(n) => self.episode_line(show.map_or(0, |s| s.id), n),
            None => current.file_name.clone(),
        };
        let mut tags: Vec<SharedString> = Vec::new();
        tags.extend(
            current
                .target
                .as_ref()
                .map(|t| t.source.as_str())
                .filter(|s| !s.is_empty())
                .map(SharedString::from),
        );
        tags.extend(
            parse_filename(&current.file_name)
                .resolution
                .or_else(|| parse_filename(&current.title).resolution)
                .map(SharedString::from),
        );
        tags.extend(
            codec(&current.title)
                .or_else(|| codec(&current.file_name))
                .map(SharedString::from),
        );
        b.set_torrent_still(self.still_or_cover(show, number));
        b.set_torrent_title(title.into());
        b.set_torrent_episode(episode.into());
        b.set_torrent_release(
            format!("{}, {}", current.title, human_size(current.total_size)).into(),
        );
        b.set_torrent_tags(ModelRc::new(VecModel::from(tags)));
        self.sync_torrent_stats();
    }

    pub(super) fn sync_torrent_stats(&self) {
        let (Some(ui), Some(current)) = (self.ui(), &self.torrents.current) else {
            return;
        };
        let b = ui.global::<Browse>();
        let s = &self.torrents.stats;
        let (label, glyph) = self.torrent_state_label();
        b.set_torrent_state(label.into());
        b.set_torrent_state_icon(icon(glyph));
        b.set_torrent_state_icon_spin(crate::icons::spins(glyph));
        b.set_torrent_paused(s.state == State::Paused);

        let (position, duration) = if current.duration > 0.0 {
            (current.position, current.duration)
        } else {
            self.store
                .watch(&current.key)
                .ok()
                .flatten()
                .map_or((0.0, 0.0), |r| (r.position, r.duration))
        };
        let part = if duration > 0.0 {
            (position / duration).clamp(0.0, 1.0) as f32
        } else {
            -1.0
        };
        let pieces: Vec<i32> = s
            .pieces
            .iter()
            .map(|p| match *p {
                MAP_BEHIND => 1,
                MAP_PLAYHEAD => 2,
                MAP_AHEAD => 3,
                _ => 0,
            })
            .collect();
        let head = head_of(&pieces).unwrap_or(part);
        b.set_torrent_progress(part);
        b.set_torrent_head(head);
        b.set_torrent_playhead(crate::fmt::time(position).into());
        b.set_torrent_duration(
            if duration > 0.0 {
                crate::fmt::time(duration)
            } else {
                String::new()
            }
            .into(),
        );
        self.torrents.set_pieces(&b, &pieces);

        let (buffered, size) = buffered_text(s.buffered_ahead, current.file_size, duration);
        b.set_torrent_down(speed_text(s.down_bps).into());
        b.set_torrent_chart_line(chart_line(&self.torrents.samples).into());
        b.set_torrent_up(speed_text(s.up_bps).into());
        b.set_torrent_sent(format!("{} sent", human_size(s.session_up)).into());
        b.set_torrent_buffered(buffered.into());
        b.set_torrent_buffered_size(size.into());
        b.set_torrent_peers(s.peers.to_string().into());
        b.set_torrent_seeds(crate::fmt::count(s.seeds as usize, "seed").into());
        b.set_torrent_memory(human_size(s.ram_used).into());
        b.set_torrent_memory_of(format!("of {}", human_size(s.ram_budget)).into());
        b.set_torrent_memory_part(s.ram_used as f32 / s.ram_budget.max(1) as f32);
    }

    fn torrent_layout(&self) -> Layout {
        let (cols, wide) = self.ui().map_or((4, true), |ui| {
            let b = ui.global::<Browse>();
            (b.get_torrent_cols().max(1) as usize, b.get_torrent_wide())
        });
        let at = self
            .torrents
            .rows
            .iter()
            .position(|r| Some(r.file) == self.torrents.current.as_ref().map(|c| c.file_index));
        Layout {
            active: self.torrents.is_open(),
            episodes: self.torrents.rows.len(),
            recent: self.recent_entries().count(),
            cols,
            wide,
            at_episode: self.torrents.last_episode.or(at).unwrap_or(0),
            at_recent: self.torrents.last_recent,
        }
    }

    pub(crate) fn input_torrents(&mut self, input: Input) -> Option<Action> {
        let layout = self.torrent_layout();
        match input.key {
            Key::Escape | Key::Backspace => return Some(Action::Back),
            Key::Up | Key::Down | Key::Left | Key::Right => {
                self.torrents.stop = layout.step(layout.settle(self.torrents.stop), input.key);
                match focus::spot(self.torrents.stop) {
                    Spot::Episode(i) => self.torrents.last_episode = Some(i),
                    Spot::Recent(i) => self.torrents.last_recent = i,
                    Spot::Button(_) => {}
                }
                if let Some(ui) = self.ui() {
                    ui.global::<Browse>()
                        .set_torrent_focused(self.torrents.stop);
                }
                return None;
            }
            Key::Enter | Key::Space => match focus::spot(self.torrents.stop) {
                Spot::Button(ADD) => self.open_add_sheet(),
                Spot::Button(WATCH) => self.torrent_watch(),
                Spot::Button(PAUSE) => self.torrent_toggle_pause(),
                Spot::Button(STOP) => self.torrent_stop(),
                Spot::Button(SEARCH) => return Some(Action::Search),
                Spot::Button(_) => {}
                Spot::Recent(i) => self.torrent_resume(i),
                Spot::Episode(i) => self.torrent_play_row(i),
            },
            _ => return None,
        }
        if self.screen == Screen::Torrents {
            self.sync_torrents();
        }
        None
    }

    pub(super) fn torrent_rows_seen(&mut self, episodes: Option<usize>, recent: Option<usize>) {
        let before = (self.torrents.episodes_seen, self.torrents.history_seen);
        if let Some(first) = episodes {
            self.torrents.episodes_seen = first;
        }
        if let Some(first) = recent {
            self.torrents.history_seen = first;
        }
        if before != (self.torrents.episodes_seen, self.torrents.history_seen)
            && self.screen == Screen::Torrents
        {
            self.sync_torrents();
        }
    }

    pub(super) fn torrent_watch(&mut self) {
        let Some(current) = self.torrents.current.clone() else {
            return;
        };
        self.set_torrent_paused(false);
        if self.parked() && self.torrent_playing() {
            self.resume_paused();
        } else if self.torrent_playing() {
            self.open_remote();
        } else {
            let file = current.file_index;
            self.torrent_switch_file(current, file);
        }
    }

    pub(super) fn torrent_play_row(&mut self, index: usize) {
        let (Some(row), Some(mut current)) = (
            self.torrents.rows.get(index).cloned(),
            self.torrents.current.clone(),
        ) else {
            return;
        };
        if row.file == current.file_index {
            self.torrent_watch();
            return;
        }
        self.set_torrent_paused(false);
        current.target = current.target.and_then(|t| {
            let (_, episode) = row.key.parse_al().filter(|(show, _)| *show == t.show)?;
            Some(Target {
                wanted: Wanted {
                    episode,
                    absolute: t
                        .wanted
                        .absolute
                        .and_then(|a| (a + episode).checked_sub(t.wanted.episode)),
                    ..t.wanted
                },
                ..t
            })
        });
        current.key = row.key;
        current.show = row.show;
        current.position = 0.0;
        current.duration = 0.0;
        self.torrents.last_episode = None;
        self.torrent_switch_file(current, row.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(episode: u32, absolute: Option<u32>) -> Target {
        Target {
            show: 1,
            title: "T".into(),
            wanted: Wanted {
                episode,
                absolute,
                ..Wanted::default()
            },
            choice: None,
            source: String::new(),
        }
    }

    #[test]
    fn absolute_numbers_are_shifted_to_the_season() {
        assert_eq!(episode_shift(Some(27), Some(&target(2, Some(27)))), 25);
        assert_eq!(episode_shift(Some(2), Some(&target(2, Some(27)))), 0);
        assert_eq!(episode_shift(None, Some(&target(2, None))), 0);
        assert_eq!(episode_shift(Some(4), None), 0);
    }

    #[test]
    fn the_playhead_sits_in_the_middle_of_its_pieces() {
        assert_eq!(head_of(&[1, 2, 3, 0]), Some(0.375));
        assert_eq!(head_of(&[1, 2, 2, 0]), Some(0.5));
        assert_eq!(head_of(&[0, 0]), None);
    }

    #[test]
    fn the_codec_is_read_from_the_release_name() {
        assert_eq!(codec("[Judas] Show (BD 1080p HEVC x265)"), Some("HEVC"));
        assert_eq!(codec("Show.S01E01.1080p.AV1.mkv"), Some("AV1"));
        assert_eq!(codec("Show 1080p H.264"), Some("H.264"));
        assert_eq!(codec("Show 1080p"), None);
    }

    #[test]
    fn a_recent_row_reads_the_episode_and_what_is_left() {
        let seen = |watched, left: &str| Seen {
            watched,
            left: left.into(),
            part: -1.0,
        };
        assert_eq!(
            recent_line(Some(5), &seen(false, "9 min left")),
            "Episode 5, 9 min left"
        );
        assert_eq!(recent_line(Some(5), &seen(true, "")), "Episode 5, watched");
        assert_eq!(recent_line(Some(5), &seen(false, "")), "Episode 5");
        assert_eq!(recent_line(None, &seen(true, "")), "Watched");
        assert_eq!(recent_line(None, &seen(false, "")), "");
    }
}
