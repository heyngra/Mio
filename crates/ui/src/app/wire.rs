use super::App;
use super::accountsui;
use super::bitlockerui;
use super::cardmenu;
use super::choiceui;
use super::eapui;
use super::editui;
use super::extensionsui;
use super::findui;
use super::fixmatch;
use super::hostsui;
use super::libmenu;
use super::listui;
use super::onboardingui;
use super::picker;
use super::releases;
use super::sharesui;
use super::sheets;
use super::statusfacet;
use super::torrents;
use super::with_app;
use super::with_app_now;
use crate::rows::{Marker, Row};
use crate::screen::{Action, Screen};
use crate::tracks::Menu;
use crate::{AppWindow, OverlayKind, RowData};
use slint::{ComponentHandle, ModelRc, VecModel};

fn by_screen(preview: fn(&mut App, usize), series: fn(&mut App, usize)) -> impl Fn(i32) + 'static {
    move |i| {
        with_app(move |a| {
            if a.screen == Screen::Preview {
                preview(a, i as usize);
            } else {
                series(a, i as usize);
            }
        });
    }
}

pub(super) fn wire_callbacks(ui: &AppWindow) {
    onboardingui::wire(ui);
    accountsui::wire(ui);
    choiceui::wire(ui);
    extensionsui::wire(ui);
    hostsui::wire(ui);
    sharesui::wire(ui);
    eapui::wire(ui);
    bitlockerui::wire(ui);
    super::bluetooth::entry::wire(ui);
    sheets::wire(ui);
    picker::wire(ui);
    releases::wire(ui);
    statusfacet::wire(ui);
    listui::wire(ui);
    editui::wire(ui);
    cardmenu::wire(ui);
    libmenu::wire(ui);
    fixmatch::wire(ui);
    ui.on_key(|text, shift, ctrl| {
        with_app_now(move |a| a.key(text.as_str(), shift, ctrl)).unwrap_or(false)
    });
    torrents::wire(ui);
    findui::wire(ui);
    ui.on_row_clicked(|i| {
        with_app(move |a| a.row_clicked(i as usize));
    });
    ui.on_toolbar_clicked(|i| {
        with_app(move |a| a.toolbar_clicked(i as usize));
    });
    ui.on_search_clicked(|| {
        with_app(move |a| a.handle(Action::Search));
    });
    ui.on_osk_typed(|text| {
        with_app(move |a| a.osk_typed(text.as_str()));
    });
    ui.on_osk_suggest(|index| {
        with_app(move |a| a.search_suggestion_picked(index as usize));
    });
    ui.on_osk_close(|| {
        with_app(App::close_osk);
    });
    let p = ui.global::<crate::Player>();
    p.on_pointer_moved(|| {
        with_app(App::pointer_moved);
    });
    p.on_video_down(|x, y| {
        with_app(move |a| a.video_down(x, y));
    });
    p.on_video_move(|x, y, w, h| {
        with_app(move |a| a.video_move(x, y, w, h));
    });
    p.on_video_up(|x, _y, w, _h| {
        with_app(move |a| a.video_up(x, w));
    });
    p.on_video_cancel(|| {
        with_app(App::video_cancel);
    });
    p.on_seek_scrub(|f| {
        with_app(move |a| a.seek_scrub(f));
    });
    p.on_seek_commit(|f| {
        with_app(move |a| a.seek_commit(f));
    });
    p.on_toggle_pause(|| {
        with_app(App::toggle_pause);
    });
    p.on_jump(|d| {
        with_app(move |a| a.jump(d));
    });
    p.on_speed_menu(|| {
        with_app(App::toggle_speed_menu);
    });
    p.on_speed_scrub(|f| {
        with_app(move |a| a.speed_scrub(f));
    });
    p.on_speed_commit(|f| {
        with_app(move |a| a.speed_commit(f));
    });
    p.on_speed_step(|d| {
        with_app(move |a| a.speed_step(d));
    });
    p.on_speed_pick(|i| {
        with_app(move |a| a.speed_pick(i as usize));
    });
    p.on_popup_close(|| {
        with_app(App::close_popup);
    });
    p.on_sleep_menu(|| {
        with_app(App::toggle_sleep_menu);
    });
    p.on_sleep_pick(|i| {
        with_app(move |a| a.sleep_pick(i as usize));
    });
    p.on_sleep_now(|| {
        with_app(App::sleep_now);
    });
    p.on_keep_watching(|| {
        with_app(App::keep_watching);
    });
    p.on_open_sheet(|i| {
        with_app(move |a| a.toggle_menu(Menu::from_tab(i)));
    });
    p.on_sheet_pick(|i| {
        with_app(move |a| a.pick(i as usize));
    });
    p.on_sheet_step(|i, d| {
        with_app(move |a| a.sheet_step(i as usize, d));
    });
    p.on_sheet_option(|i, j| {
        with_app(move |a| a.sheet_option(i as usize, j as usize));
    });
    p.on_sheet_switch(|i, on| {
        with_app(move |a| a.sheet_switch(i as usize, on));
    });
    p.on_next_cancel(|| {
        with_app(App::cancel_next);
    });
    p.on_next_change(|| {
        with_app(App::next_change);
    });
    p.on_next_play_skipped(|| {
        with_app(App::play_skipped);
    });
    p.on_skip(|| {
        with_app(App::skip);
    });
    p.on_back(|| {
        with_app(move |a| a.handle(Action::Back));
    });
    p.on_next(|| {
        with_app(App::play_next);
    });
    let b = ui.global::<crate::Browse>();
    b.on_card_clicked(|r, c| {
        with_app(move |a| a.card_clicked(r as usize, c as usize));
    });
    b.on_grid_clicked(|i| {
        with_app(move |a| a.grid_clicked(i as usize));
    });
    b.on_lib_held(|i| {
        with_app(move |a| a.library_held(i as usize));
    });
    b.on_lib_chip_picked(|i| {
        with_app(move |a| a.library_chip_picked(i as usize));
    });
    b.on_series_back(|| {
        with_app(App::series_back);
    });
    b.on_series_source_picked(by_screen(
        App::preview_source_picked,
        App::series_source_picked,
    ));
    b.on_series_action_picked(by_screen(App::preview_action, App::series_action));
    b.on_series_range_picked(by_screen(
        App::preview_range_picked,
        App::series_range_picked,
    ));
    b.on_series_episode_picked(by_screen(
        App::preview_item_picked,
        App::series_episode_picked,
    ));
    b.on_series_tab_picked(by_screen(App::preview_tab_picked, App::series_tab_picked));
    b.on_series_related_picked(by_screen(
        App::preview_item_picked,
        App::series_related_picked,
    ));
    b.on_series_skip_filler(|| {
        with_app(App::series_skip_filler);
    });
    b.on_series_synopsis_picked(|| {
        with_app(|a| {
            if a.screen == Screen::Preview {
                a.preview_synopsis_picked();
            } else {
                a.series_synopsis_picked();
            }
        });
    });
    b.on_schedule_week_picked(|i| {
        with_app(move |a| a.schedule_mode_picked(i as usize));
    });
    b.on_schedule_my_list_toggled(|| {
        with_app(move |a| a.schedule_toggle(true));
    });
    b.on_schedule_hide_aired_toggled(|| {
        with_app(move |a| a.schedule_toggle(false));
    });
    b.on_schedule_today(|| {
        with_app(move |a| a.schedule_shift(0));
    });
    b.on_schedule_shift(|d| {
        with_app(move |a| a.schedule_shift(d as i64));
    });
    b.on_schedule_show(|d, i| {
        with_app(move |a| a.schedule_show_clicked(d as usize, i as usize));
    });
    b.on_schedule_season_picked(|i| {
        with_app(move |a| a.schedule_poster_clicked(i as usize));
    });
    b.on_shows_back(|| {
        with_app(App::shows_back);
    });
    b.on_shows_next(|| {
        with_app(App::shows_next);
    });
    b.on_shows_picked(|i| {
        with_app(move |a| a.shows_picked(i as usize));
    });
    b.on_shows_seen(|n| {
        with_app(move |a| a.shows_seen(n as usize));
    });
    b.on_schedule_sort_clicked(|| {
        with_app(App::schedule_sort_clicked);
    });
    b.on_schedule_season_seen(|n| {
        with_app(move |a| a.schedule_season_seen(n as usize));
    });
    b.on_search_focus(|| {
        with_app(App::search_focus);
    });
    b.on_search_clear(|| {
        with_app(App::search_clear);
    });
    b.on_search_filters_toggled(|| {
        with_app(App::search_filters_toggled);
    });
    b.on_search_scope_picked(|i| {
        with_app(move |a| a.search_scope_picked(i as usize));
    });
    b.on_search_chip_picked(|i| {
        with_app(move |a| a.search_chip_picked(i as usize));
    });
    b.on_search_result(|s, c| {
        with_app(move |a| a.search_result(s as usize, c as usize));
    });
    b.on_search_more(|s| {
        with_app(move |a| a.search_more(s as usize));
    });
    b.on_files_drive(|i| {
        with_app(move |a| a.files_drive(i as usize));
    });
    b.on_files_drive_held(|i| {
        with_app(move |a| a.files_drive_held(i as usize));
    });
    b.on_files_row(|i| {
        with_app(move |a| a.files_row(i as usize));
    });
    b.on_files_crumb(|i| {
        with_app(move |a| a.files_crumb(i as usize));
    });
    b.on_files_add_folder(|| {
        with_app(App::files_add_folder);
    });
    b.on_files_refresh(|| {
        with_app(App::files_refresh);
    });
    b.on_files_detail_started(|i| {
        with_app(move |a| a.files_detail_start(i as usize));
    });
    b.on_files_search(|| {
        with_app(App::files_search);
    });
    b.on_files_sort(|| {
        with_app(App::files_sort);
    });
    b.on_files_hidden(|| {
        with_app(App::files_hidden);
    });
    b.on_hero_play(|| {
        with_app(move |a| a.hero_action(0));
    });
    b.on_hero_episodes(|| {
        with_app(move |a| a.hero_action(1));
    });
    b.on_hero_details(|| {
        with_app(App::hero_details);
    });
    b.on_shelf_more(|row| {
        with_app(move |a| a.shelf_more(row as usize));
    });
    b.on_grid_cols_changed(|n| {
        with_app(move |a| a.grid_cols(n as usize));
    });
    let settings = ui.global::<crate::Settings>();
    settings.on_nav_picked(|i| {
        with_app(move |a| a.cat_clicked(i as usize));
    });
    settings.on_row_picked(|i| {
        with_app(move |a| a.settings_row(i as usize));
    });
    ui.global::<crate::SettingsSliders>().on_changed(|id, v| {
        with_app(move |a| a.settings_slider(id as usize, v));
    });
    ui.global::<crate::SettingsSwatches>().on_picked(|id, i| {
        with_app(move |a| a.settings_swatch(id as usize, i as usize));
    });
    settings.on_theme_picked(|i| {
        with_app(move |a| a.pick_theme(i as usize));
    });
    ui.on_navigate(|i| {
        with_app(move |a| a.navigate(i));
    });
    ui.on_open_quick(|| {
        with_app(move |a| a.open_status_sheet(OverlayKind::Quick));
    });
    ui.on_open_mixer(|| {
        with_app(move |a| a.open_status_sheet(OverlayKind::Sound));
    });
    ui.on_toast_action(|id| {
        with_app(move |a| a.toast_action(id));
    });
    ui.on_toast_dismiss(|id| {
        with_app(move |a| a.toast_dismiss(id));
    });
    ui.on_modal_choice(|i| {
        with_app(move |a| a.modal_choice(i));
    });
}

pub(super) fn to_model(rows: &[Row]) -> ModelRc<RowData> {
    ModelRc::new(VecModel::from(row_data(rows)))
}

pub(super) fn row_data(rows: &[Row]) -> Vec<RowData> {
    rows.iter()
        .enumerate()
        .map(|(i, r)| RowData {
            kicker: r.kicker.clone().into(),
            thumb: Default::default(),
            badge: Default::default(),
            title: r.title.clone().into(),
            subtitle: r.subtitle.clone().into(),
            trailing: r.trailing.clone().into(),
            progress: r.progress.unwrap_or(-1.0),
            marker: match r.marker {
                Marker::None => 0,
                Marker::Accent => 1,
                Marker::Done => 2,
                Marker::Dim => 3,
            },
            kind: r.kind,
            corners: panel_corners(rows, i),
            icon: crate::icons::icon(&r.icon),
        })
        .collect()
}

pub(super) fn panel_corners(rows: &[Row], at: usize) -> i32 {
    let opens = at == 0 || rows[at - 1].kind != 0;
    let closes = at + 1 == rows.len() || rows[at + 1].kind != 0;
    let mut corners = 0;
    if opens {
        corners |= 1;
    }
    if closes {
        corners |= 2;
    }
    corners
}
