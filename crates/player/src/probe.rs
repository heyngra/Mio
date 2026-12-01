use std::collections::VecDeque;
use std::ffi::OsStr;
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
    queue: Mutex<Queue>,
    changed: Condvar,
    quit: AtomicBool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeRequest {
    pub path: PathBuf,
    pub size: u64,
    pub modified: i64,
    pub tag: u64,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<ProbeRequest>,
    current: Option<ProbeRequest>,
}

pub struct Prober {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Prober {
    pub fn new(ready: impl Fn(ProbeRequest, MediaInfo) + Send + 'static) -> Result<Self> {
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

    pub fn want(&self, requests: Vec<ProbeRequest>) {
        let mut queue = self.shared.queue.lock().unwrap();
        queue.pending = requests
            .into_iter()
            .filter(|request| queue.current.as_ref() != Some(request))
            .collect();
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
    ] {
        mpv.set_option(name, value)?;
    }
    mpv.headless_defaults()?;
    mpv.initialize()?;
    Ok(mpv)
}

fn next(shared: &Shared) -> Option<ProbeRequest> {
    let mut queue = shared.queue.lock().unwrap();
    let request = queue.pending.pop_front();
    queue.current.clone_from(&request);
    request
}

fn run(shared: &Shared, ready: &dyn Fn(ProbeRequest, MediaInfo)) {
    loop {
        {
            let mut queue = shared.queue.lock().unwrap();
            while queue.pending.is_empty() && !shared.quit.load(Ordering::SeqCst) {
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
                while let Some(request) = next(shared) {
                    ready(request, MediaInfo::default());
                }
                continue;
            }
        };
        while let Some(request) = next(shared) {
            if shared.quit.load(Ordering::SeqCst) {
                return;
            }
            let info = probe(&mpv, &request.path, &shared.quit).unwrap_or_default();
            ready(request, info);
        }
    }
}

fn probe(mpv: &Mpv, path: &Path, quit: &AtomicBool) -> Option<MediaInfo> {
    mpv.command_os(&[OsStr::new("loadfile"), path.as_os_str()])
        .ok()?;
    if !wait_for(mpv, quit, |e| matches!(e, Event::FileLoaded)) {
        let _ = mpv.command(&["stop"]);
        return None;
    }
    let info = read(mpv);
    let _ = mpv.command(&["stop"]);
    wait_for(mpv, quit, |e| matches!(e, Event::EndFile { .. }));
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
