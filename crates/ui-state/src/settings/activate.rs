use super::SettingsState;
use super::items::Adjusted;
use super::items::BtPick;
use super::items::DevicePick;
use super::items::Item;
use super::items::Outcome;
use super::items::PadPick;
use crate::bluetooth::PadScan;
use crate::nightlight::WARMTH_STEP;
use crate::prefs::Prefs;
use crate::screen::Action;
use crate::updates::UpdateAction;
use crate::vpn::VpnAction;

impl SettingsState {
    pub fn activate(&mut self, index: usize, prefs: &mut Prefs) -> Option<Outcome> {
        let item = *self.items.get(index)?;
        if !matches!(item, Item::Forget | Item::DevForget) {
            self.confirm_forget = false;
        }
        match item {
            Item::Theme => {
                prefs.step_theme(1);
                Some(Outcome::PrefsChanged)
            }
            Item::Scale => {
                prefs.step_scale(1, self.scale_cap);
                Some(Outcome::PrefsChanged)
            }
            Item::Timezone => Some(Outcome::Action(Action::OpenTimezone)),
            Item::ReduceMotion => {
                prefs.reduce_motion = !prefs.reduce_motion;
                Some(Outcome::PrefsChanged)
            }
            Item::Clock24h => {
                prefs.clock_24h = !prefs.clock_24h;
                Some(Outcome::PrefsChanged)
            }
            Item::TitleLanguage => {
                prefs.titles = crate::prefs::cycle(
                    &mio_anilist::TitleLanguage::ALL,
                    mio_anilist::TitleLanguage::ALL
                        .iter()
                        .position(|t| *t == prefs.titles)
                        .unwrap_or(0),
                    1,
                );
                Some(Outcome::PrefsChanged)
            }
            Item::DimIdle => {
                prefs.dim_idle = !prefs.dim_idle;
                Some(Outcome::PrefsChanged)
            }
            Item::DimFiller => {
                prefs.dim_filler = !prefs.dim_filler;
                Some(Outcome::PrefsChanged)
            }
            Item::SkipFiller => {
                prefs.skip_filler = !prefs.skip_filler;
                Some(Outcome::PrefsChanged)
            }
            Item::NightLight => {
                prefs.night.on = !prefs.night.on;
                Some(Outcome::PrefsChanged)
            }
            Item::NightWarmth => None,
            Item::DevButtons => Some(Outcome::Device(DevicePick::Buttons)),
            Item::DevButton(i) => Some(Outcome::Device(DevicePick::Button(i))),
            Item::DevDelay => Some(Outcome::Device(DevicePick::Delay)),
            Item::DevConnect => Some(Outcome::Device(DevicePick::Connect)),
            Item::DevForget => {
                self.confirm_forget = !self.confirm_forget;
                (!self.confirm_forget).then_some(Outcome::Device(DevicePick::Forget))
            }
            Item::DevVolume
            | Item::BtMissing
            | Item::Version
            | Item::Screen
            | Item::Wired
            | Item::Brightness
            | Item::Data
            | Item::Model
            | Item::Processor
            | Item::Memory
            | Item::Graphics
            | Item::Licence(_)
            | Item::NoGamepad
            | Item::StickSpace => None,
            Item::Licences => Some(Outcome::Action(Action::OpenLicences)),
            Item::ClearCache => Some(Outcome::Action(Action::ClearCache)),
            Item::DefaultSpeed
            | Item::OpenEpisode
            | Item::FrameSync
            | Item::Countdown
            | Item::AudioLanguage
            | Item::SubtitleLanguage
            | Item::SubBackground
            | Item::VolumeStep
            | Item::VolumeBoost
            | Item::NightSchedule
            | Item::NightFrom
            | Item::NightTo => Some(Outcome::Choose(item)),
            Item::AudioEvener => {
                prefs.evener = !prefs.evener;
                Some(Outcome::PrefsChanged)
            }
            Item::SubSize | Item::SubPosition => None,
            Item::SubColor => {
                prefs.step_sub_color(1);
                Some(Outcome::PrefsChanged)
            }
            Item::AniSkip => {
                prefs.aniskip = !prefs.aniskip;
                Some(Outcome::PrefsChanged)
            }
            Item::GuessChapters => {
                prefs.guess_chapters = !prefs.guess_chapters;
                Some(Outcome::PrefsChanged)
            }
            Item::KeepStyling => {
                prefs.sub_keep_styling = !prefs.sub_keep_styling;
                Some(Outcome::PrefsChanged)
            }
            Item::LowBatteryThumbs => {
                prefs.thumbs_on_low_battery = !prefs.thumbs_on_low_battery;
                Some(Outcome::PrefsChanged)
            }
            Item::AutoSkip => {
                prefs.auto_skip = !prefs.auto_skip;
                Some(Outcome::PrefsChanged)
            }
            Item::AutoplayNext => {
                prefs.autoplay_next = !prefs.autoplay_next;
                Some(Outcome::PrefsChanged)
            }
            Item::CheckUpdates => Some(Outcome::Action(Action::CheckExtensionUpdates)),
            Item::Update(button) => Some(Outcome::Action(Action::Update(UpdateAction::Button(
                button,
            )))),
            Item::UpdateVersion => Some(Outcome::Action(Action::Update(UpdateAction::Check))),
            Item::UpdatePrevious => Some(Outcome::Action(Action::Update(UpdateAction::RollBack))),
            Item::UpdateFeed => Some(Outcome::Action(Action::Update(UpdateAction::Feed))),
            Item::UpdateCheck => {
                prefs.update_check = !prefs.update_check;
                Some(Outcome::PrefsChanged)
            }
            Item::UpdateDownload => {
                prefs.update_download = !prefs.update_download;
                Some(Outcome::PrefsChanged)
            }
            Item::AddRepository => Some(Outcome::Action(Action::AddRepository)),
            Item::Extension(i) => Some(Outcome::Action(Action::OpenExtension(i))),
            Item::Repository(i) => Some(Outcome::Action(Action::RemoveRepository(i))),
            Item::Network(i) => Some(Outcome::Network(i)),
            Item::WifiRadio => Some(Outcome::WifiRadio),
            Item::JoinHidden => Some(Outcome::Action(Action::JoinHiddenNetwork)),
            Item::VpnProfile(i) => Some(Outcome::Action(Action::Vpn(VpnAction::Profile(i)))),
            Item::VpnScope => Some(Outcome::Action(Action::Vpn(VpnAction::Scope))),
            Item::VpnKillSwitch => Some(Outcome::Action(Action::Vpn(VpnAction::KillSwitch))),
            Item::VpnImport => Some(Outcome::Action(Action::Vpn(VpnAction::Import))),
            Item::Output(i) => Some(Outcome::Output(i)),
            Item::PauseOnDisconnect => Some(Outcome::Action(Action::PauseOnDisconnect)),
            Item::Developer => Some(Outcome::Action(Action::DeveloperMode)),
            Item::DevControl => Some(Outcome::Action(Action::RemoteControl)),
            Item::DevPaired(i) => Some(Outcome::Action(Action::ForgetPairing(i))),
            Item::BtRadio => Some(Outcome::Bluetooth(BtPick::Radio)),
            Item::BtPaired(i) => Some(Outcome::Bluetooth(BtPick::Paired(i))),
            Item::BtFound(i) => Some(Outcome::Bluetooth(BtPick::Found(i))),
            Item::PadPaired(i) => Some(Outcome::Bluetooth(BtPick::Pad(i))),
            Item::PadFound(i) => Some(Outcome::Bluetooth(BtPick::PadFound(i))),
            Item::PadScan => {
                (self.pads_scan != PadScan::NoAdapter).then_some(Outcome::Bluetooth(BtPick::Scan))
            }
            Item::Keyboard => Some(Outcome::Action(Action::OpenKeyboard)),
            Item::TouchGestures => {
                prefs.touch_gestures = !prefs.touch_gestures;
                Some(Outcome::PrefsChanged)
            }
            Item::Gamepad(i) => Some(Outcome::Pad(PadPick::Open(i))),
            Item::PadButton(i) => Some(Outcome::Pad(PadPick::Button(i))),
            Item::PadReset => Some(Outcome::Pad(PadPick::Reset)),
            Item::Account(i) => Some(Outcome::Action(Action::AccountButton(i))),
            Item::SyncPrimary => Some(Outcome::Action(Action::SwitchPrimary)),
            Item::MarkWatched => {
                prefs.step_mark_watched(1);
                Some(Outcome::PrefsChanged)
            }
            Item::PrivateMode => {
                prefs.private_mode = !prefs.private_mode;
                Some(Outcome::PrefsChanged)
            }
            Item::ShareCache => {
                prefs.share_cache = !prefs.share_cache;
                Some(Outcome::PrefsChanged)
            }
            Item::MalAdult => {
                prefs.mal_adult = !prefs.mal_adult;
                Some(Outcome::PrefsChanged)
            }
            Item::EpisodeAlerts => {
                prefs.episode_alerts = !prefs.episode_alerts;
                Some(Outcome::PrefsChanged)
            }
            Item::Subtitles => {
                prefs.subtitles = !prefs.subtitles;
                Some(Outcome::PrefsChanged)
            }
            Item::Volume => {
                prefs.muted = !prefs.muted;
                Some(Outcome::PrefsChanged)
            }
            Item::TorrentMemory => Some(Outcome::Action(Action::TorrentMemory)),
            Item::TorrentKeepBack => Some(Outcome::Action(Action::TorrentKeepBack)),
            Item::TorrentUpload => Some(Outcome::Action(Action::TorrentUpload)),
            Item::TorrentUploadLimit => Some(Outcome::Action(Action::TorrentUploadLimit)),
            Item::TorrentHistory => Some(Outcome::Action(Action::OpenTorrentHistory)),
            Item::TorrentClear => Some(Outcome::Action(Action::ClearTorrentHistory)),
            Item::Folders => Some(Outcome::Action(Action::OpenFolders)),
            Item::HiddenShows if !prefs.hidden.is_empty() => Some(Outcome::Choose(item)),
            Item::HiddenShows => None,
            Item::Eject => Some(Outcome::Action(Action::EjectStick)),
            Item::Forget => {
                if self.confirm_forget {
                    self.confirm_forget = false;
                    Some(Outcome::Action(Action::ForgetDevice))
                } else {
                    self.confirm_forget = true;
                    None
                }
            }
        }
    }

    pub fn adjust(&mut self, index: usize, delta: i32, prefs: &mut Prefs) -> Adjusted {
        match self.items.get(index) {
            Some(Item::Theme) => {
                prefs.step_theme(delta);
                Adjusted::Prefs
            }
            Some(Item::Scale) => {
                prefs.step_scale(delta, self.scale_cap);
                Adjusted::Prefs
            }
            Some(Item::ReduceMotion) => {
                prefs.reduce_motion = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::Clock24h) => {
                prefs.clock_24h = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::Volume) => {
                prefs.step_volume(delta * i32::from(prefs.volume_step));
                Adjusted::Prefs
            }
            Some(Item::Subtitles) => {
                prefs.subtitles = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::Brightness) => Adjusted::Brightness(delta * 10),
            Some(Item::NightLight) => {
                prefs.night.on = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::NightWarmth) => {
                prefs.night.step_warmth(delta * WARMTH_STEP);
                Adjusted::Prefs
            }
            Some(Item::SubSize) => {
                prefs.step_sub_size(delta);
                Adjusted::Prefs
            }
            Some(Item::SubPosition) => {
                prefs.step_sub_pos(delta);
                Adjusted::Prefs
            }
            Some(Item::SubColor) => {
                prefs.step_sub_color(delta);
                Adjusted::Prefs
            }
            Some(Item::MarkWatched) => {
                prefs.step_mark_watched(delta);
                Adjusted::Prefs
            }
            Some(Item::PrivateMode) => {
                prefs.private_mode = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::ShareCache) => {
                prefs.share_cache = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::MalAdult) => {
                prefs.mal_adult = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::EpisodeAlerts) => {
                prefs.episode_alerts = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::UpdateCheck) => {
                prefs.update_check = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::UpdateDownload) => {
                prefs.update_download = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::TitleLanguage) => {
                prefs.titles = crate::prefs::cycle(
                    &mio_anilist::TitleLanguage::ALL,
                    mio_anilist::TitleLanguage::ALL
                        .iter()
                        .position(|t| *t == prefs.titles)
                        .unwrap_or(0),
                    delta,
                );
                Adjusted::Prefs
            }
            Some(
                item @ (Item::DimIdle
                | Item::DimFiller
                | Item::SkipFiller
                | Item::AudioEvener
                | Item::AniSkip
                | Item::GuessChapters
                | Item::KeepStyling
                | Item::LowBatteryThumbs
                | Item::AutoSkip
                | Item::AutoplayNext),
            ) => {
                let on = delta > 0;
                match item {
                    Item::DimIdle => prefs.dim_idle = on,
                    Item::DimFiller => prefs.dim_filler = on,
                    Item::SkipFiller => prefs.skip_filler = on,
                    Item::AudioEvener => prefs.evener = on,
                    Item::AniSkip => prefs.aniskip = on,
                    Item::GuessChapters => prefs.guess_chapters = on,
                    Item::KeepStyling => prefs.sub_keep_styling = on,
                    Item::LowBatteryThumbs => prefs.thumbs_on_low_battery = on,
                    Item::AutoSkip => prefs.auto_skip = on,
                    _ => prefs.autoplay_next = on,
                }
                Adjusted::Prefs
            }
            Some(Item::DevButtons) => Adjusted::Device(DevicePick::Buttons, delta),
            Some(Item::DevButton(i)) => Adjusted::Device(DevicePick::Button(*i), delta),
            Some(Item::DevDelay) => Adjusted::Device(DevicePick::Delay, delta),
            Some(Item::DevVolume) => Adjusted::Device(DevicePick::Volume, delta),
            _ => match self.switches.iter().find(|(id, _)| *id == index) {
                Some((_, on)) if *on == (delta > 0) => Adjusted::Kept,
                Some(_) => Adjusted::Toggle,
                None => Adjusted::Nothing,
            },
        }
    }
}
