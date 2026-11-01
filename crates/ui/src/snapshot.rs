use std::path::{Path, PathBuf};
use std::time::Duration;

use slint::{ComponentHandle, Timer, TimerMode};

use crate::AppWindow;
use crate::app::{Step, with_app};

pub fn script(clip: Option<PathBuf>) -> Vec<(Step, Option<&'static str>)> {
    use Step::*;
    let mut steps = vec![
        (Wait, Some("home")),
        (
            Keys(&["\u{f701}", "\u{f702}", "\u{f702}"]),
            Some("home-selected"),
        ),
        (Rail(2), Some("library")),
        (Keys(&["\u{f703}", "\u{f701}"]), Some("library-selected")),
        (Keys(&["\n"]), Some("series")),
        (Keys(&["\u{1b}"]), None),
        (Rail(1), None),
        (
            Keys(&["f", "r", "i", "e", "r", "e", "n"]),
            Some("search-typing"),
        ),
        (OpenKeyboard, Some("search-osk")),
        (Keys(&["\u{1b}"]), None),
        (Rail(6), Some("settings")),
        (Keys(&["\u{f703}"]), Some("settings-page")),
        (
            Keys(&["\u{1b}", "\u{f701}", "\u{f701}"]),
            Some("settings-sound"),
        ),
        (
            Keys(&["\u{f701}", "\u{f701}", "\u{f701}", "\u{f703}", "\n"]),
            Some("folders"),
        ),
        (Keys(&["\u{1b}", "\u{1b}"]), None),
        (Rail(4), None),
        (
            Keys(&[
                "\u{f701}", "\u{f701}", "\u{f701}", "\u{f701}", "\u{f701}", "\u{f701}", "\n",
            ]),
            Some("browser"),
        ),
        (Keys(&["\u{1b}"]), None),
    ];
    if let Some(clip) = clip {
        steps.push((Play(clip), None));
        steps.push((Wait, None));
        steps.push((Wait, None));
        steps.push((Wait, Some("player")));
        steps.push((Keys(&["z"]), Some("player-controls")));
        steps.push((Keys(&["e"]), Some("player-episodes")));
        steps.push((Keys(&["\u{f703}"]), Some("player-subs")));
        steps.push((Keys(&["\u{f703}", "\u{f703}"]), Some("player-video")));
        steps.push((Keys(&["\u{1b}"]), None));
        steps.push((Keys(&["c"]), Some("player-chapters")));
        steps.push((Keys(&["\u{1b}"]), None));
        steps.push((Keys(&["i"]), Some("player-stats")));
        steps.push((NextCard, Some("player-next")));
        for _ in 0..16 {
            steps.push((Wait, None));
        }
        steps.push((Wait, Some("player-autoplay")));
    }
    steps.push((Quit, None));
    steps
}

pub fn torrent_script(repo: String) -> Vec<(Step, Option<&'static str>)> {
    use Step::*;
    const FRIEREN: i64 = 154587;
    const DOWN: &str = "\u{f701}";
    const RIGHT: &str = "\u{f703}";
    const ESC: &str = "\u{1b}";
    let waits = |n: usize| std::iter::repeat_n((Wait, None), n);
    let mut steps: Vec<(Step, Option<&'static str>)> = vec![(Wait, None), (Wait, None)];
    steps.push((Act(crate::screen::Action::AddRepository), None));
    steps.push((Type(repo), Some("65-extension-add")));
    steps.push((Keys(&["\n"]), None));
    steps.extend(waits(5));
    steps.push((Rail(6), None));
    steps.push((
        Keys(&[DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, RIGHT]),
        Some("27-settings-extensions"),
    ));
    steps.push((Act(crate::screen::Action::OpenShow(FRIEREN)), None));
    steps.extend(waits(3));
    steps.push((Wait, Some("03-preview-sources")));
    steps.push((Find(FRIEREN, 1), None));
    steps.extend(waits(4));
    steps.push((Wait, Some("10-torrent-picker")));
    steps.push((Keys(&["\n"]), None));
    steps.extend(waits(6));
    steps.push((Wait, Some("player-stream")));
    steps.push((Seek(0.6), None));
    steps.push((Wait, Some("player-seek-1s")));
    steps.push((Wait, None));
    steps.push((Wait, Some("19-player-buffering")));
    steps.extend(waits(6));
    steps.push((Keys(&["z"]), Some("player-bar-buffered")));
    steps.push((Scrub(0.62), None));
    steps.push((Wait, Some("player-scrub-thumbnail")));
    steps.push((ScrubEnd, None));
    steps.extend(waits(4));
    steps.push((Keys(&["e"]), None));
    steps.push((Keys(&[RIGHT]), Some("15-player-subs")));
    steps.push((Keys(&[ESC]), None));
    steps.push((Seek(0.81), None));
    steps.extend(waits(4));
    steps.push((Seek(0.85), None));
    steps.extend(waits(8));
    steps.push((Wait, Some("70-player-next-release")));
    steps.extend(waits(14));
    steps.push((Wait, Some("player-next-episode")));
    steps.push((Keys(&[ESC, ESC]), None));
    steps.push((Rail(5), None));
    steps.push((Wait, Some("08-torrents")));
    steps.push((Rail(6), None));
    steps.push((
        Keys(&[DOWN, DOWN, DOWN, DOWN, DOWN, RIGHT]),
        Some("69-settings-torrents"),
    ));
    steps.push((Act(crate::screen::Action::OpenTorrentHistory), None));
    steps.push((Wait, Some("02-library-torrents")));
    steps.push((
        Act(crate::screen::Action::ClearTorrentHistory),
        Some("clear-history-confirm"),
    ));
    steps.push((
        Keys(&["
"]),
        None,
    ));
    steps.push((Wait, Some("library-torrents-cleared")));
    steps.push((Rail(5), None));
    steps.push((Wait, Some("torrents-cleared")));
    steps.push((Keys(&["\n"]), None));
    steps.push((
        Type(
            "magnet:?xt=urn:btih:a696049ef51b79a880a2d555e967ca6d1d84bc89&x.pe=127.0.0.1:8791"
                .into(),
        ),
        None,
    ));
    steps.extend(waits(3));
    steps.push((Wait, Some("09-torrent-add")));
    steps.push((Keys(&[ESC, ESC]), None));
    steps.push((Quit, None));
    steps
}

pub fn start(ui: &AppWindow, dir: PathBuf, steps: Vec<(Step, Option<&'static str>)>) {
    let _ = std::fs::create_dir_all(&dir);
    if let Some(size) = window_size() {
        ui.window().set_size(size);
    }
    let weak = ui.as_weak();
    let mut queue = steps.into_iter();
    let timer = Timer::default();
    timer.start(
        TimerMode::Repeated,
        Duration::from_millis(1200),
        move || {
            let Some((step, name)) = queue.next() else {
                return;
            };
            with_app(|app| app.run_step(step));
            if let Some(name) = name {
                let weak = weak.clone();
                let path = dir.join(format!("{name}.png"));
                Timer::single_shot(Duration::from_millis(600), move || {
                    if let Some(ui) = weak.upgrade() {
                        capture(&ui, &path);
                    }
                });
            }
        },
    );
    std::mem::forget(timer);
}

fn window_size() -> Option<slint::PhysicalSize> {
    let value = std::env::var("MIO_WINDOW").ok()?;
    let (w, h) = value.split_once('x')?;
    let w: u32 = w.trim().parse().ok()?;
    let h: u32 = h.trim().parse().ok()?;
    (w > 0 && h > 0).then(|| slint::PhysicalSize::new(w, h))
}

fn capture(ui: &AppWindow, path: &Path) {
    match ui.window().take_snapshot() {
        Ok(buffer) => {
            let (w, h) = (buffer.width(), buffer.height());
            match write_png(path, w, h, buffer.as_bytes()) {
                Ok(()) => println!("snapshot: {} ({w}x{h})", path.display()),
                Err(e) => eprintln!("snapshot: cannot write {}: {e}", path.display()),
            }
        }
        Err(e) => eprintln!("snapshot: {e}"),
    }
}

pub fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = crc32(&out[start..]);
        out.extend(crc.to_be_bytes());
    }
    let row = w as usize * 4;
    let mut raw = Vec::with_capacity((row + 1) * h as usize);
    for line in rgba.chunks(row) {
        raw.push(0);
        raw.extend_from_slice(line);
    }
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        z.push(blocks.peek().is_none() as u8);
        z.extend((block.len() as u16).to_le_bytes());
        z.extend((!(block.len() as u16)).to_le_bytes());
        z.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}
