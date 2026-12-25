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

fn preference_switch(item: Item, prefs: &mut Prefs) -> Option<&mut bool> {
    Some(match item {
        Item::ReduceMotion => &mut prefs.reduce_motion,
        Item::Clock24h => &mut prefs.clock_24h,
        Item::DimIdle => &mut prefs.dim_idle,
        Item::DimFiller => &mut prefs.dim_filler,
        Item::SkipFiller => &mut prefs.skip_filler,
        Item::NightLight => &mut prefs.night.on,
        Item::AudioEvener => &mut prefs.evener,
        Item::AniSkip => &mut prefs.aniskip,
        Item::GuessChapters => &mut prefs.guess_chapters,
        Item::KeepStyling => &mut prefs.sub_keep_styling,
        Item::LowBatteryThumbs => &mut prefs.thumbs_on_low_battery,
        Item::AutoSkip => &mut prefs.auto_skip,
        Item::AutoplayNext => &mut prefs.autoplay_next,
        Item::UpdateCheck => &mut prefs.update_check,
        Item::UpdateDownload => &mut prefs.update_download,
        Item::PrivateMode => &mut prefs.private_mode,
        Item::ShareCache => &mut prefs.share_cache,
        Item::MalAdult => &mut prefs.mal_adult,
        Item::EpisodeAlerts => &mut prefs.episode_alerts,
        Item::Subtitles => &mut prefs.subtitles,
        _ => return None,
    })
}

fn step_preference(item: Item, delta: i32, prefs: &mut Prefs, scale_cap: f32) -> bool {
    match item {
        Item::Theme => prefs.step_theme(delta),
        Item::Scale => prefs.step_scale(delta, scale_cap),
        Item::SubColor => prefs.step_sub_color(delta),
        Item::MarkWatched => prefs.step_mark_watched(delta),
        Item::TitleLanguage => {
            let all = &mio_anilist::TitleLanguage::ALL;
            let at = all
                .iter()
                .position(|&title| title == prefs.titles)
                .unwrap_or(0);
            prefs.titles = crate::prefs::cycle(all, at, delta);
        }
        _ => return false,
    }
    true
}

impl SettingsState {
    pub fn activate(&mut self, index: usize, prefs: &mut Prefs) -> Option<Outcome> {
        let item = *self.items.get(index)?;
        if !matches!(item, Item::Forget | Item::DevForget) {
            self.confirm_forget = false;
        }
        if let Some(on) = preference_switch(item, prefs) {
            *on = !*on;
            return Some(Outcome::PrefsChanged);
        }
        if step_preference(item, 1, prefs, self.scale_cap) {
            return Some(Outcome::PrefsChanged);
        }
        match item {
            Item::ScreenMap => Some(Outcome::Action(Action::MoveScreen)),
            Item::ScreenIdentify => Some(Outcome::Action(Action::IdentifyScreens)),
            Item::ScreenRole => Some(Outcome::Action(Action::ChooseScreenRole)),
            Item::ScreenSize => Some(Outcome::Action(Action::ChooseScreenSize)),
            Item::ScreenRate => Some(Outcome::Action(Action::ChooseScreenRate)),
            Item::ScreenMain => Some(Outcome::Action(Action::MakeScreenMain)),
            Item::Timezone => Some(Outcome::Action(Action::OpenTimezone)),
            Item::DevButtons => Some(Outcome::Device(DevicePick::Buttons)),
            Item::DevButton(i) => Some(Outcome::Device(DevicePick::Button(i))),
            Item::DevDelay => Some(Outcome::Device(DevicePick::Delay)),
            Item::DevConnect => Some(Outcome::Device(DevicePick::Connect)),
            Item::DevForget => {
                self.confirm_forget = !self.confirm_forget;
                (!self.confirm_forget).then_some(Outcome::Device(DevicePick::Forget))
            }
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
            | Item::NightTo
            | Item::UpdateChannel
            | Item::ScrollOrientation => Some(Outcome::Choose(item)),
            Item::CheckUpdates => Some(Outcome::Action(Action::CheckExtensionUpdates)),
            Item::Update(button) => Some(Outcome::Action(Action::Update(UpdateAction::Button(
                button,
            )))),
            Item::UpdateVersion => Some(Outcome::Action(Action::Update(UpdateAction::Check))),
            Item::UpdatePrevious => Some(Outcome::Action(Action::Update(UpdateAction::RollBack))),
            Item::UpdateFeed => Some(Outcome::Action(Action::Update(UpdateAction::Feed))),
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
            Item::Pppoe => Some(Outcome::Action(Action::OpenPppoe)),
            Item::Output(i) => Some(Outcome::Output(i)),
            Item::PauseOnDisconnect => Some(Outcome::Action(Action::PauseOnDisconnect)),
            Item::Developer => Some(Outcome::Action(Action::DeveloperMode)),
            Item::DevControl => Some(Outcome::Action(Action::RemoteControl)),
            Item::DevPaired(i) => Some(Outcome::Action(Action::ForgetPairing(i))),
            Item::BtRadio => Some(Outcome::Bluetooth(BtPick::Radio)),
            Item::BtRefresh => Some(Outcome::Bluetooth(BtPick::Refresh)),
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
            Item::StickPartitions => Some(Outcome::Action(Action::OpenPartitions)),
            Item::Partition(action) => Some(Outcome::Action(Action::Partition(action))),
            Item::Eject => Some(Outcome::Action(Action::EjectStick)),
            Item::Forget => {
                self.confirm_forget = !self.confirm_forget;
                (!self.confirm_forget).then_some(Outcome::Action(Action::ForgetDevice))
            }
            _ => None,
        }
    }

    pub fn adjust(&mut self, index: usize, delta: i32, prefs: &mut Prefs) -> Adjusted {
        let Some(item) = self.item_at(index) else {
            return Adjusted::Nothing;
        };
        if let Some(on) = preference_switch(item, prefs) {
            *on = delta > 0;
            return Adjusted::Prefs;
        }
        if step_preference(item, delta, prefs, self.scale_cap) {
            return Adjusted::Prefs;
        }
        match item {
            Item::Volume => prefs.step_volume(delta * i32::from(prefs.volume_step)),
            Item::NightWarmth => prefs.night.step_warmth(delta * WARMTH_STEP),
            Item::SubSize => prefs.step_sub_size(delta),
            Item::SubPosition => prefs.step_sub_pos(delta),
            Item::Brightness => return Adjusted::Brightness(delta * 10),
            Item::DevButtons => return Adjusted::Device(DevicePick::Buttons, delta),
            Item::DevButton(i) => return Adjusted::Device(DevicePick::Button(i), delta),
            Item::DevDelay => return Adjusted::Device(DevicePick::Delay, delta),
            Item::DevVolume => return Adjusted::Device(DevicePick::Volume, delta),
            _ => {
                return match self.switches.get(index).copied().flatten() {
                    Some(on) if on == (delta > 0) => Adjusted::Kept,
                    Some(_) => Adjusted::Toggle,
                    None => Adjusted::Nothing,
                };
            }
        }
        Adjusted::Prefs
    }
}
