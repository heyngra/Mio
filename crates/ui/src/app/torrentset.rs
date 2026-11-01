use mio_store::torrent_history;
use mio_torrent::Budget;

use super::App;
use super::picker::Pick;
use crate::overlays::{Kind, Modal};
use crate::screen::{Action, Screen};
use crate::settings::TorrentsView;
use crate::torrent_prefs::{
    KEEP_BACK_CHOICES, TorrentPrefs, memory_choice_text, memory_choices, upload_limit_choices,
};

impl App {
    pub(super) fn torrents_view(&self) -> TorrentsView {
        let prefs = &self.torrents.prefs;
        TorrentsView {
            memory: prefs.memory_text(self.torrents.automatic),
            keep_back: prefs.keep_back_text(),
            upload: prefs.upload,
            upload_limit: prefs.upload_limit_text(),
        }
    }

    pub(super) fn handle_torrent_settings(&mut self, action: Action) {
        let automatic = self.torrents.automatic;
        let prefs = self.torrents.prefs;
        match action {
            Action::TorrentMemory => {
                let choices = memory_choices(automatic);
                let at = choices.iter().position(|c| *c == prefs.memory).unwrap_or(0);
                let labels = choices
                    .iter()
                    .map(|c| memory_choice_text(*c, automatic))
                    .collect();
                self.open_picker_at(Pick::TorrentMemory, "Memory for torrents", labels, at);
            }
            Action::TorrentKeepBack => {
                let at = KEEP_BACK_CHOICES
                    .iter()
                    .position(|c| *c == prefs.keep_back)
                    .unwrap_or(0);
                let labels = KEEP_BACK_CHOICES.iter().map(|c| format!("{c}%")).collect();
                self.open_picker_at(Pick::TorrentKeepBack, "Keep for seeking back", labels, at);
            }
            Action::TorrentUpload => {
                self.torrents.prefs.upload = !prefs.upload;
                self.torrent_prefs_changed();
            }
            Action::TorrentUploadLimit => {
                let choices = upload_limit_choices();
                let at = choices
                    .iter()
                    .position(|c| *c == prefs.upload_limit)
                    .unwrap_or(0);
                let labels = choices
                    .iter()
                    .map(|c| {
                        TorrentPrefs {
                            upload_limit: *c,
                            ..prefs
                        }
                        .upload_limit_text()
                    })
                    .collect();
                self.open_picker_at(Pick::TorrentUploadLimit, "Upload limit", labels, at);
            }
            Action::OpenTorrentHistory => self.open_torrent_history(),
            Action::ClearTorrentHistory => {
                self.overlays.push_modal(
                    Modal::new(
                        Kind::Warn,
                        "trash-2",
                        "Clear the torrent history?",
                        "Clear history",
                        Some(Action::ConfirmClearTorrentHistory),
                    )
                    .body("The shows you watched from torrents are forgotten. Your watch progress stays.")
                    .secondary("Cancel", None)
                    .danger()
                    .key("clear-torrent-history"),
                );
                self.sync_overlays();
            }
            Action::ConfirmClearTorrentHistory => self.clear_torrent_history(),
            _ => {}
        }
    }

    pub(super) fn torrent_setting_picked(&mut self, pick: Pick, index: usize) {
        let automatic = self.torrents.automatic;
        let prefs = &mut self.torrents.prefs;
        match pick {
            Pick::TorrentMemory => {
                if let Some(choice) = memory_choices(automatic).get(index) {
                    prefs.memory = *choice;
                }
            }
            Pick::TorrentKeepBack => {
                if let Some(share) = KEEP_BACK_CHOICES.get(index) {
                    prefs.keep_back = *share;
                }
            }
            Pick::TorrentUploadLimit => {
                if let Some(limit) = upload_limit_choices().get(index) {
                    prefs.upload_limit = *limit;
                }
            }
            _ => return,
        }
        self.torrent_prefs_changed();
    }

    fn torrent_prefs_changed(&mut self) {
        let prefs = self.torrents.prefs;
        if !prefs.save(&*self.store) {
            self.save_failed = true;
        }
        self.torrents.budget = prefs.budget(self.torrents.automatic);
        if let Some(engine) = &self.torrents.engine {
            apply_to(engine, &prefs, self.torrents.budget);
        }
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
    }

    fn open_torrent_history(&mut self) {
        self.leave_screen();
        self.screen = Screen::Library;
        self.rebuild_library();
        self.library_show_torrents();
        self.show_screen();
    }

    pub(super) fn clear_torrent_history(&mut self) {
        if let Err(e) = torrent_history::clear(&*self.store) {
            eprintln!("mio: cannot clear the torrent history: {e:#}");
            self.push_toast(crate::overlays::Toast::new(
                Kind::Warn,
                "trash-2",
                "Could not clear the torrent history",
            ));
            return;
        }
        self.torrents.history.clear();
        self.torrents.history_loaded = true;
        self.refresh_streamed();
        self.push_toast(crate::overlays::Toast::new(
            Kind::Info,
            "trash-2",
            "Torrent history cleared",
        ));
        match self.screen {
            Screen::Settings => self.sync_settings(),
            Screen::Library => self.sync_library(),
            _ => {}
        }
        if self.screen == Screen::Torrents {
            self.sync_torrents();
        }
    }
}

pub(super) fn apply_to(engine: &mio_torrent::Engine, prefs: &TorrentPrefs, budget: Budget) {
    engine.set_budget(budget.torrent_bytes);
    engine.set_keep_behind(prefs.keep_behind_bytes(budget));
    engine.set_upload(prefs.upload, prefs.upload_bps());
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_torrent::{Config, Engine};

    fn quiet() -> Config {
        Config {
            dht: false,
            disable_trackers: true,
            ..Config::default()
        }
    }

    #[test]
    fn the_settings_reach_a_running_engine() {
        let engine = Engine::start(quiet());
        let automatic = Budget {
            torrent_bytes: 4 << 30,
            mpv_bytes: 150 << 20,
        };
        let prefs = TorrentPrefs {
            memory: Some(1 << 30),
            keep_back: 20,
            upload: true,
            upload_limit: Some(500_000),
        };
        apply_to(&engine, &prefs, prefs.budget(automatic));
        let applied = engine.applied();
        assert_eq!(applied.budget_bytes, 1 << 30);
        assert_eq!(applied.keep_behind_bytes, (1u64 << 30) * 20 / 100);
        assert_eq!(applied.upload_bps, Some(500_000));
        assert!(!applied.upload_on);

        let defaults = TorrentPrefs::default();
        apply_to(&engine, &defaults, defaults.budget(automatic));
        let applied = engine.applied();
        assert_eq!(applied.budget_bytes, 4 << 30);
        assert_eq!(applied.keep_behind_bytes, (4u64 << 30) / 10);
        assert_eq!(applied.upload_bps, None);
    }
}
