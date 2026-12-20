use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::mpv::{Event, Player as Mpv};

pub struct Frame {
    pub time: f64,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

const WIDTH: u32 = 320;
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const REOPEN_AFTER: Duration = Duration::from_secs(2);
const REOPEN_MAX: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Want {
    file: Option<OsString>,
    generation: u64,
    time: Option<f64>,
    paused: bool,
}

struct Shared {
    want: Mutex<Want>,
    changed: Condvar,
    quit: AtomicBool,
}

pub struct Thumbnailer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Thumbnailer {
    pub fn new(ready: impl Fn(Frame) + Send + 'static) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("mio-thumbs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let shared = Arc::new(Shared {
            want: Mutex::new(Want::default()),
            changed: Condvar::new(),
            quit: AtomicBool::new(false),
        });
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("mio-thumbs".into())
            .spawn(move || {
                if let Err(e) = run(&worker, &dir, &ready) {
                    eprintln!("mio: seek previews are off: {e:#}");
                }
                let _ = std::fs::remove_dir_all(&dir);
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn open(&self, file: Option<&Path>) {
        self.open_os(file.map(Path::as_os_str));
    }

    pub fn open_source(&self, source: Option<&str>) {
        self.open_os(source.map(OsStr::new));
    }

    fn open_os(&self, source: Option<&OsStr>) {
        let mut want = self.shared.want.lock().unwrap();
        let closing = source.is_none();
        want.file = source.map(OsStr::to_owned);
        want.generation += 1;
        want.time = None;
        if closing {
            self.shared.changed.notify_one();
        }
    }

    pub fn request(&self, seconds: f64) {
        let mut want = self.shared.want.lock().unwrap();
        want.time = Some(seconds);
        self.shared.changed.notify_one();
    }

    pub fn set_paused(&self, paused: bool) {
        let mut want = self.shared.want.lock().unwrap();
        if want.paused != paused {
            want.paused = paused;
            if paused {
                want.time = None;
            }
            self.shared.changed.notify_one();
        }
    }
}

impl Drop for Thumbnailer {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::SeqCst);
        self.shared.changed.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(shared: &Shared, dir: &Path, ready: &dyn Fn(Frame)) -> Result<()> {
    let mpv = Mpv::new()?;
    let outdir = dir.to_string_lossy().into_owned();
    let scale = format!("scale=w={WIDTH}:h=-2");
    for (name, value) in [
        ("vo", "image"),
        ("vo-image-format", "jpg"),
        ("vo-image-jpeg-quality", "75"),
        ("vo-image-outdir", outdir.as_str()),
        ("vf", scale.as_str()),
        ("hwdec", "no"),
        ("aid", "no"),
        ("sid", "no"),
        ("sub-auto", "no"),
        ("pause", "yes"),
        ("keep-open", "yes"),
        ("idle", "yes"),
        ("hr-seek", "no"),
        ("vd-lavc-skiploopfilter", "all"),
        ("vd-lavc-threads", "2"),
        ("demuxer-max-bytes", "8MiB"),
    ] {
        mpv.set_option(name, value)?;
    }
    mpv.headless_defaults()?;
    mpv.initialize()?;
    let mut generation = 0;
    let mut loaded = false;
    let mut current: Option<OsString> = None;
    let mut tried = Instant::now();
    let mut reopen_after = REOPEN_AFTER;
    loop {
        let (file, time) = {
            let mut want = shared.want.lock().unwrap();
            while !shared.quit.load(Ordering::SeqCst)
                && !(want.generation != generation && want.file.is_none())
                && (want.paused || want.time.is_none())
            {
                want = shared.changed.wait(want).unwrap();
            }
            if shared.quit.load(Ordering::SeqCst) {
                return Ok(());
            }
            if want.file.is_none() {
                generation = want.generation;
                (Some(None), None)
            } else {
                let file = (want.generation != generation).then(|| {
                    generation = want.generation;
                    want.file.clone()
                });
                (file, want.time.take())
            }
        };
        if let Some(file) = file {
            current = file;
            loaded = load(&mpv, current.as_deref(), dir, &shared.quit);
            tried = Instant::now();
            reopen_after = REOPEN_AFTER;
            clear(dir);
        } else if !loaded && time.is_some() && current.is_some() && tried.elapsed() >= reopen_after
        {
            loaded = load(&mpv, current.as_deref(), dir, &shared.quit);
            tried = Instant::now();
            reopen_after = (reopen_after * 2).min(REOPEN_MAX);
            clear(dir);
        }
        let Some(time) = time.filter(|_| loaded) else {
            continue;
        };
        clear(dir);
        if mpv
            .command(&["seek", &format!("{time:.3}"), "absolute+keyframes"])
            .is_err()
            || !wait_for(&mpv, &shared.quit, |e| matches!(e, Event::PlaybackRestart))
        {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && !shared.quit.load(Ordering::Acquire) {
            {
                let want = shared.want.lock().unwrap();
                if want.generation != generation || want.time.is_some() || want.paused {
                    break;
                }
            }
            if let Some(file) = newest(dir)
                && let Some((width, height, rgb)) =
                    std::fs::read(&file).ok().and_then(|b| decode(&b))
            {
                let stale = {
                    let want = shared.want.lock().unwrap();
                    want.generation != generation || want.time.is_some() || want.paused
                };
                if !stale {
                    ready(Frame {
                        time,
                        width,
                        height,
                        rgb,
                    });
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn load(mpv: &Mpv, source: Option<&OsStr>, dir: &Path, quit: &AtomicBool) -> bool {
    match source {
        Some(path) => {
            if mpv.command_os(&[OsStr::new("loadfile"), path]).is_err() {
                return false;
            }
            let deadline = Instant::now() + FRAME_TIMEOUT;
            let mut loaded = false;
            let mut restarted = false;
            let mut failed = false;
            while !restarted && !failed {
                if quit.load(Ordering::Acquire) {
                    return false;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                mpv.wait_events(left.as_secs_f64().min(0.1), |e| {
                    if failed || restarted {
                        return;
                    }
                    match e {
                        Event::FileLoaded if !loaded => loaded = true,
                        Event::PlaybackRestart if loaded => restarted = true,
                        Event::EndFile { .. } | Event::Shutdown => failed = true,
                        _ => {}
                    }
                });
            }
            if failed || !loaded {
                return false;
            }
            if restarted {
                let deadline = Instant::now() + Duration::from_millis(500);
                while newest(dir).is_none()
                    && Instant::now() < deadline
                    && !quit.load(Ordering::Acquire)
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            true
        }
        None => {
            let _ = mpv.command(&["stop"]);
            false
        }
    }
}

pub(crate) fn wait_for(mpv: &Mpv, quit: &AtomicBool, done: impl Fn(&Event) -> bool) -> bool {
    let deadline = Instant::now() + FRAME_TIMEOUT;
    let mut hit = None;
    while hit.is_none() {
        if quit.load(Ordering::Acquire) {
            return false;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        mpv.wait_events(left.as_secs_f64().min(0.1), |e| {
            if hit.is_none() {
                if done(&e) {
                    hit = Some(true);
                } else if matches!(e, Event::EndFile { .. } | Event::Shutdown) {
                    hit = Some(false);
                }
            }
        });
    }
    hit == Some(true)
}

fn newest(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "jpg"))
        .max()
}

fn decode(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(
        zune_core::bytestream::ZCursor::new(bytes),
        options,
    );
    let rgb = decoder.decode().ok()?;
    let (w, h) = decoder.dimensions()?;
    (rgb.len() == w * h * 3).then_some((w as u32, h as u32, rgb))
}

fn clear(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
