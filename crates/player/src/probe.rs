use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use anyhow::Result;

use crate::mpv::{Event, Player as Mpv};
use crate::thumbs::wait_for;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfo {
    pub duration: Option<f64>,
    pub video: Option<String>,
    pub height: Option<u32>,
    pub audio: Vec<String>,
    pub subs: Vec<String>,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<VecDeque<PathBuf>>,
    changed: Condvar,
    quit: AtomicBool,
}

pub struct Prober {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Prober {
    pub fn new(ready: impl Fn(PathBuf, MediaInfo) + Send + 'static) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("mio-probe".into())
            .spawn(move || run(&worker, &ready))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn want(&self, paths: Vec<PathBuf>) {
        *self.shared.queue.lock().unwrap() = paths.into();
        self.shared.changed.notify_one();
    }
}

impl Drop for Prober {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::SeqCst);
        self.shared.changed.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn open() -> Result<Mpv> {
    let mpv = Mpv::new()?;
    for (name, value) in [
        ("vo", "null"),
        ("ao", "null"),
        ("vid", "no"),
        ("sid", "no"),
        ("sub-auto", "no"),
        ("audio-file-auto", "no"),
        ("pause", "yes"),
        ("idle", "yes"),
        ("cache", "no"),
        ("demuxer-readahead-secs", "0"),
        ("terminal", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
        ("osc", "no"),
    ] {
        mpv.set_option(name, value)?;
    }
    mpv.initialize()?;
    Ok(mpv)
}

fn next(shared: &Shared) -> Option<PathBuf> {
    shared.queue.lock().unwrap().pop_front()
}

fn run(shared: &Shared, ready: &dyn Fn(PathBuf, MediaInfo)) {
    loop {
        {
            let mut queue = shared.queue.lock().unwrap();
            while queue.is_empty() && !shared.quit.load(Ordering::SeqCst) {
                queue = shared.changed.wait(queue).unwrap();
            }
        }
        if shared.quit.load(Ordering::SeqCst) {
            return;
        }
        let mpv = match open() {
            Ok(mpv) => mpv,
            Err(e) => {
                eprintln!("mio: cannot read file details: {e:#}");
                shared.queue.lock().unwrap().clear();
                continue;
            }
        };
        while let Some(path) = next(shared) {
            if shared.quit.load(Ordering::SeqCst) {
                return;
            }
            let info = probe(&mpv, &path).unwrap_or_default();
            ready(path, info);
        }
    }
}

fn probe(mpv: &Mpv, path: &Path) -> Option<MediaInfo> {
    let source = path.to_string_lossy();
    mpv.command(&["loadfile", &source]).ok()?;
    if !wait_for(mpv, |e| matches!(e, Event::FileLoaded)) {
        let _ = mpv.command(&["stop"]);
        return None;
    }
    let info = read(mpv);
    let _ = mpv.command(&["stop"]);
    wait_for(mpv, |e| matches!(e, Event::EndFile { .. }));
    Some(info)
}

fn read(mpv: &Mpv) -> MediaInfo {
    let mut info = MediaInfo {
        duration: mpv.get_f64("duration").filter(|d| *d > 0.0),
        ..MediaInfo::default()
    };
    let count = mpv
        .get_string("track-list/count")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    for i in 0..count {
        let get = |field: &str| mpv.get_string(&format!("track-list/{i}/{field}"));
        let lang = get("lang").filter(|l| !l.is_empty());
        match get("type").as_deref() {
            Some("video") if get("albumart").as_deref() != Some("yes") => {
                if info.video.is_none() {
                    info.video = get("codec").filter(|c| !c.is_empty());
                    info.height = get("demux-h").and_then(|h| h.trim().parse().ok());
                }
            }
            Some("audio") => info.audio.extend(lang),
            Some("sub") => info.subs.extend(lang),
            _ => {}
        }
    }
    info
}
