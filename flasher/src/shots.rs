use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;

use slint::{ComponentHandle, SharedString};

use crate::app::arc;
use crate::{AppWindow, Row, Seg, Step, Theme};

fn row(title: &str, sub: &str, tag: &str, kind: i32, enabled: bool) -> Row {
    Row {
        title: title.into(),
        sub: sub.into(),
        tag: tag.into(),
        tag_kind: kind,
        enabled,
    }
}

fn seg(name: &str, detail: &str, action: &str, kind: i32, weight: f32) -> Seg {
    Seg {
        name: name.into(),
        detail: detail.into(),
        action: action.into(),
        kind,
        weight,
    }
}

fn step(title: &str, value: &str, state: i32) -> Step {
    Step {
        title: title.into(),
        value: value.into(),
        state,
    }
}

fn model<T: Clone + 'static>(items: Vec<T>) -> slint::ModelRc<T> {
    slint::ModelRc::new(slint::VecModel::from(items))
}

fn sticks(ui: &AppWindow, selected: i32) {
    ui.set_sticks(model(vec![
        row("SanDisk Ultra", "32 GB, Mio", "Fits", 1, true),
        row("Kingston DataTraveler", "64 GB, Files", "Fits", 1, true),
        row("Verbatim Store n Go", "2 GB", "Single slot", 2, true),
        row("Generic Flash Disk", "1 GB", "Too small", 3, false),
    ]));
    ui.set_stick_selected(selected);
}

fn mio(kinds: [i32; 5], actions: bool) -> Vec<Seg> {
    let names = [
        ("ESP", "256 MB", 256.0),
        ("root-a", "600 MB", 600.0),
        ("data", "256 MB", 256.0),
        ("root-b", "600 MB", 600.0),
        ("Free", "28.1 GB", 28803.0),
    ];
    let label = |k: i32| match k {
        0 => "Kept",
        1 => "Replaced",
        2 => "New",
        5 => "Erased",
        _ => "",
    };
    names
        .iter()
        .zip(kinds)
        .map(|(&(n, d, w), k)| seg(n, d, if actions || k == 5 { label(k) } else { "" }, k, w))
        .collect()
}

fn result(ui: &AppWindow, kind: i32, icon: &str, title: &str, sub: &str, left: &str, right: &str) {
    ui.set_page(5);
    ui.set_result_kind(kind);
    ui.set_result_icon(icon.into());
    ui.set_result_title(title.into());
    ui.set_result_sub(sub.into());
    ui.set_result_left(left.into());
    ui.set_result_right(right.into());
    ui.set_result_right_icon(if kind == 0 { "" } else { "retry" }.into());
    ui.set_result_ring("".into());
}

fn running(ui: &AppWindow, progress: f32, steps: Vec<Step>, stats: [&str; 3]) {
    ui.set_page(4);
    ui.set_run_title("Flashing SanDisk Ultra".into());
    ui.set_progress(progress);
    ui.set_steps(model(steps));
    ui.set_stats(model(
        stats.iter().map(|s| SharedString::from(*s)).collect(),
    ));
}

fn flash_page(ui: &AppWindow, erase: bool, countdown: i32) {
    ui.set_page(3);
    ui.set_image_title("Mio 0.4.0".into());
    ui.set_image_sub("412 MB".into());
    ui.set_image_trust(1);
    ui.set_stick_title("SanDisk Ultra".into());
    ui.set_stick_sub("32 GB".into());
    ui.set_erase(erase);
    ui.set_note_kind(if erase { 2 } else { 1 });
    ui.set_note(
        if erase {
            "Everything on SanDisk Ultra will be erased"
        } else {
            "Saved data is kept"
        }
        .into(),
    );
    ui.set_countdown(countdown);
}

fn frame(ui: &AppWindow, n: usize) -> &'static str {
    ui.set_releases(model(vec![
        row("Mio 0.4.0", "412 MB, 20 Nov", "Latest", 1, true),
        row("Mio 0.4.0-rc.2", "411 MB, 14 Nov", "Pre-release", 4, true),
        row("Mio 0.3.2", "398 MB, 2 Nov", "", 0, true),
    ]));
    ui.set_files(model(vec![row(
        "mio-0.4.0-dev.img",
        "1.2 GB",
        "Not verified",
        2,
        true,
    )]));
    ui.set_preview_ready(true);
    ui.set_preview_error("".into());
    ui.set_erase_shown(true);
    ui.set_media_shown(true);
    ui.set_media_on(false);
    match n {
        0 => {
            ui.set_page(0);
            "start"
        }
        1 => {
            ui.set_page(1);
            ui.set_tab(0);
            ui.set_releases_state(1);
            ui.set_release_selected(0);
            sticks(ui, 0);
            ui.set_can_next(true);
            "releases"
        }
        2 => {
            ui.set_page(1);
            ui.set_tab(1);
            ui.set_file_selected(0);
            sticks(ui, 1);
            ui.set_can_next(true);
            "file"
        }
        3 => {
            ui.set_page(1);
            ui.set_tab(0);
            ui.set_releases_state(2);
            ui.set_sticks(model(Vec::new()));
            ui.set_can_next(false);
            "offline"
        }
        4 => {
            ui.set_page(2);
            ui.set_stick_size("29.8 GB".into());
            ui.set_before(model(mio([0, 0, 0, 0, 4], false)));
            ui.set_after(model(mio([1, 1, 0, 0, 4], true)));
            ui.set_erase(false);
            "preview"
        }
        5 => {
            ui.set_page(2);
            ui.set_before(model(mio([5, 5, 5, 5, 4], false)));
            ui.set_after(model(mio([2, 2, 2, 2, 4], true)));
            ui.set_erase(true);
            "preview-erase"
        }
        6 => {
            ui.set_page(2);
            ui.set_stick_size("58.6 GB".into());
            ui.set_before(model(vec![seg("Files", "exFAT, 58.6 GB", "", 0, 60006.0)]));
            ui.set_after(model(vec![
                seg("Files", "exFAT, 56.8 GB", "Shrunk", 3, 58174.0),
                seg("ESP", "256 MB", "New", 2, 256.0),
                seg("root-a", "660 MB", "New", 2, 660.0),
                seg("data", "256 MB", "New", 2, 256.0),
                seg("root-b", "660 MB", "New", 2, 660.0),
            ]));
            ui.set_erase(false);
            ui.set_media_shown(false);
            "preview-shrink"
        }
        7 => {
            flash_page(ui, false, 5);
            "flash-locked"
        }
        8 => {
            flash_page(ui, true, 0);
            "flash-erase"
        }
        9 => {
            running(
                ui,
                0.46,
                vec![
                    step("Download and write", "190 MB / 412 MB", 1),
                    step("Verify download", "", 0),
                    step("Write partition table", "", 0),
                    step("Read back", "", 0),
                    step("Eject", "", 0),
                ],
                ["46%", "18.2 MB/s", "0:12 left"],
            );
            "flashing"
        }
        10 => {
            running(
                ui,
                0.88,
                vec![
                    step("Download and write", "412 MB", 2),
                    step("Verify download", "", 2),
                    step("Write partition table", "", 2),
                    step("Read back", "1.1 GB / 1.4 GB", 1),
                    step("Eject", "", 0),
                ],
                ["88%", "142 MB/s", "0:02 left"],
            );
            "read-back"
        }
        11 => {
            result(
                ui,
                0,
                "check",
                "Done",
                "SanDisk Ultra is safe to remove",
                "Flash another",
                "Close",
            );
            "done"
        }
        12 => {
            result(ui, 1, "alert", "Checksum mismatch", "", "Close", "Retry");
            "mismatch"
        }
        13 => {
            ui.set_page(2);
            ui.set_stick_size("29.8 GB".into());
            ui.set_before(model(mio([0, 0, 0, 0, 4], false)));
            let mut after = mio([1, 1, 0, 0, 4], true);
            after.pop();
            after.push(seg("Anime", "exFAT, 20.0 GB", "New", 2, 20480.0));
            after.push(seg("Free", "8.1 GB", "", 4, 8323.0));
            ui.set_after(model(after));
            ui.set_erase(false);
            ui.set_media_on(true);
            ui.set_media_share(0.74);
            ui.set_media_label("Anime".into());
            ui.set_media_size("20".into());
            "preview-anime"
        }
        _ => {
            result(ui, 1, "usb", "Stick removed", "", "Close", "Retry");
            ui.set_result_ring(arc(0.46).into());
            "removed"
        }
    }
}

pub fn run(dir: PathBuf) {
    std::fs::create_dir_all(&dir).expect("the shot folder");
    let ui = AppWindow::new().expect("the window opens");
    ui.show().expect("the window shows");
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
        let ui = weak.upgrade().expect("the window");
        for (theme, forced) in [("dark", 1), ("light", 2)] {
            ui.global::<Theme>().set_forced(forced);
            for n in 0..15 {
                let name = frame(&ui, n);
                let shot = ui.window().take_snapshot().expect("a snapshot");
                let path = dir.join(format!("{:02}-{name}-{theme}.png", n + 1));
                let file = BufWriter::new(File::create(&path).expect("the shot file"));
                let mut encoder = png::Encoder::new(file, shot.width(), shot.height());
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder
                    .write_header()
                    .and_then(|mut w| w.write_image_data(shot.as_bytes()))
                    .expect("the shot is written");
            }
        }
        let _ = slint::quit_event_loop();
    });
    slint::run_event_loop().expect("the event loop");
}

fn save(ui: &AppWindow, dir: &std::path::Path, name: &str) {
    let shot = ui.window().take_snapshot().expect("a snapshot");
    let file =
        BufWriter::new(File::create(dir.join(format!("{name}.png"))).expect("the shot file"));
    let mut encoder = png::Encoder::new(file, shot.width(), shot.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut w| w.write_image_data(shot.as_bytes()))
        .expect("the shot is written");
}

pub fn drive(dir: PathBuf, image: String) {
    use slint::Model;
    use std::cell::Cell;
    use std::rc::Rc;

    std::fs::create_dir_all(&dir).expect("the shot folder");
    let ui = crate::app::build();
    ui.show().expect("the window shows");
    let step = Rc::new(Cell::new(0));
    let ticks = Rc::new(Cell::new(0));
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(200),
        move || {
            let ui = weak.upgrade().expect("the window");
            ticks.set(ticks.get() + 1);
            if ticks.get() > 3000 {
                eprintln!("drive: timed out at step {}", step.get());
                let _ = slint::quit_event_loop();
            }
            let next = match step.get() {
                0 => {
                    ui.invoke_start();
                    true
                }
                1 => {
                    ui.invoke_pick_tab(1);
                    true
                }
                2 => {
                    let files = ui.get_files();
                    let found = (0..files.row_count())
                        .find(|&i| files.row_data(i).is_some_and(|r| r.title == image));
                    if let Some(i) = found {
                        ui.invoke_pick_file(i as i32);
                    }
                    found.is_some()
                }
                3 => {
                    let ready = ui.get_can_next();
                    if !ready && ui.get_sticks().row_count() > 0 && ui.get_stick_selected() < 0 {
                        ui.invoke_pick_stick(0);
                    }
                    if ready {
                        save(&ui, &dir, "drive-1-source");
                        ui.invoke_go_next();
                    }
                    ready
                }
                4 => {
                    let ready = ui.get_preview_ready();
                    if ready {
                        if std::env::var_os("MIO_FLASHER_ANIME").is_some() {
                            ui.invoke_toggle_media();
                            ui.invoke_media_label_typed("Movies".into());
                            ui.set_media_label("Movies".into());
                            ui.invoke_media_size_typed("1.5".into());
                        }
                        save(&ui, &dir, "drive-2-preview");
                        ui.invoke_go_next();
                    }
                    ready
                }
                5 => {
                    if ui.get_countdown() == 5 {
                        save(&ui, &dir, "drive-3-flash");
                    }
                    let unlocked = ui.get_countdown() == 0;
                    if unlocked {
                        ui.invoke_flash();
                    }
                    unlocked
                }
                6 => {
                    if ticks.get() % 10 == 0 && ui.get_page() == 4 {
                        save(&ui, &dir, "drive-4-running");
                    }
                    let done = ui.get_page() == 5;
                    if done {
                        save(&ui, &dir, "drive-5-result");
                        eprintln!("drive: {} / {}", ui.get_result_title(), ui.get_result_sub());
                        let _ = slint::quit_event_loop();
                    }
                    done
                }
                _ => false,
            };
            if next {
                step.set(step.get() + 1);
            }
        },
    );
    slint::run_event_loop().expect("the event loop");
}
