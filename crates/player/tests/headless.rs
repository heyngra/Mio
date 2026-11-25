use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mio_player::{Player, PlayerConfig, State};

fn config() -> PlayerConfig {
    PlayerConfig {
        hwdec: "no".into(),
        mute: true,
        loop_file: false,
        ..PlayerConfig::default()
    }
}

fn new_player(wakes: Arc<AtomicUsize>) -> Option<Player> {
    let wake = move || {
        wakes.fetch_add(1, Ordering::Relaxed);
    };
    match Player::new_headless(config(), wake) {
        Ok(p) => Some(p),
        Err(e) if e.to_string().contains("could not load libmpv") => {
            assert!(std::env::var_os("MIO_TEST_VIDEO").is_none(), "{e}");
            eprintln!("skipping: {e}");
            None
        }
        Err(e) => panic!("Player::new failed: {e:#}"),
    }
}

fn clip() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MIO_TEST_VIDEO").map(PathBuf::from) {
        assert!(path.is_file(), "missing test video: {}", path.display());
        return Some(path);
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/media/bbb_1080_h264.mp4");
    if path.exists() {
        Some(path)
    } else {
        eprintln!("skipping: {} is missing", path.display());
        None
    }
}

fn poll_until(player: &Player, timeout: Duration, done: impl Fn(&State) -> bool) -> State {
    let deadline = Instant::now() + timeout;
    loop {
        let state = player.pump();
        if done(&state) || Instant::now() >= deadline {
            return State::clone(&state);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn libmpv_vo_without_render_context_reports_error() {
    let Some(clip) = clip() else { return };
    let player = match Player::new(config(), || {}) {
        Ok(p) => p,
        Err(e) if e.to_string().contains("could not load libmpv") => return,
        Err(e) => panic!("Player::new failed: {e:#}"),
    };
    player.load(&clip, 0.0).unwrap();
    let state = poll_until(&player, Duration::from_secs(5), |s| s.error.is_some());
    assert!(state.error.is_some() && !state.loaded, "{state:?}");
}

#[test]
fn missing_file_yields_error_state() {
    let Some(player) = new_player(Arc::default()) else {
        return;
    };
    let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("does-not-exist-\u{3042} 1.mkv");
    player.load(&missing, 0.0).unwrap();
    let state = poll_until(&player, Duration::from_secs(5), |s| s.error.is_some());
    assert!(state.error.is_some(), "expected an error, got {state:?}");
    assert!(!state.loaded && !state.ended);
}

#[test]
fn real_clip_loads_with_metadata() {
    let Some(clip) = clip() else { return };
    let wakes = Arc::new(AtomicUsize::new(0));
    let Some(player) = new_player(wakes.clone()) else {
        return;
    };
    player.load(&clip, 12.5).unwrap();
    let state = poll_until(&player, Duration::from_secs(10), |s| {
        s.loaded && s.duration > 0.0
    });
    assert!(state.loaded, "file never loaded: {state:?}");
    assert!(state.duration > 0.0, "no duration: {state:?}");
    assert!(state.error.is_none(), "{state:?}");
    for pair in state.chapters.windows(2) {
        assert_eq!(pair[0].end, pair[1].start);
    }
    assert!(wakes.load(Ordering::Relaxed) > 0, "wake was never called");

    player.set_pause(true);
    player.seek_relative(1.0);
    player.seek_absolute(1.0);
    player.set_audio_track(None);
    player.set_sub_track(None);
    player.set_display_fps(60.0);
    let _ = player.position();
    let _ = player.hwdec_current();
    let _ = player.container_fps();
    let state = poll_until(&player, Duration::from_secs(2), |s| s.paused);
    assert!(state.paused);
    player.stop();
}

#[test]
fn reload_resets_per_file_state() {
    let Some(clip) = clip() else { return };
    let Some(player) = new_player(Arc::default()) else {
        return;
    };
    player.load(&clip, 0.0).unwrap();
    let state = poll_until(&player, Duration::from_secs(10), |s| s.loaded);
    assert!(state.loaded);
    player.load(&clip, 0.0).unwrap();
    let state = player.pump();
    assert!(!state.ended && state.error.is_none());
    let state = poll_until(&player, Duration::from_secs(10), |s| s.loaded);
    assert!(state.loaded);
}

#[test]
fn drop_is_clean_with_and_without_activity() {
    let Some(idle) = new_player(Arc::default()) else {
        return;
    };
    drop(idle);

    let Some(clip) = clip() else { return };
    for _ in 0..3 {
        let player = new_player(Arc::default()).unwrap();
        let clone = player.clone();
        player.load(&clip, 0.0).unwrap();
        drop(player);
        let _ = clone.pump();
        drop(clone);
    }
}

fn position_near(player: &Player, target: f64, timeout: Duration) -> Option<f64> {
    let deadline = Instant::now() + timeout;
    loop {
        player.pump();
        if let Some(p) = player.position()
            && (p - target).abs() < 1.5
        {
            return Some(p);
        }
        if Instant::now() >= deadline {
            return player.position();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn position_follows_seeks_in_both_directions() {
    let Some(clip) = clip() else { return };
    let Some(player) = new_player(Arc::new(AtomicUsize::new(0))) else {
        return;
    };
    player.load(&clip, 0.0).unwrap();
    poll_until(&player, Duration::from_secs(10), |s| s.loaded);
    for paused in [true, false] {
        player.set_pause(paused);
        player.seek_absolute(7.0);
        let forward = position_near(&player, 7.0, Duration::from_secs(5));
        assert!(
            forward.is_some_and(|p| (p - 7.0).abs() < 1.5),
            "paused={paused}: forward seek reported {forward:?}"
        );
        player.seek_absolute(1.0);
        let back = position_near(&player, 1.0, Duration::from_secs(5));
        assert!(
            back.is_some_and(|p| (p - 1.0).abs() < 1.5),
            "paused={paused}: backward seek reported {back:?}"
        );
    }
}

#[test]
fn seek_previews_arrive_as_frames() {
    let Some(path) = clip() else { return };
    let (tx, rx) = std::sync::mpsc::channel();
    let thumbs = match mio_player::Thumbnailer::new(move |frame| {
        let _ = tx.send(frame);
    }) {
        Ok(t) => t,
        Err(e) => panic!("Thumbnailer::new failed: {e:#}"),
    };
    thumbs.open(Some(&path));
    for t in [30.0, 5.0] {
        thumbs.request(t);
        let started = Instant::now();
        let frame = match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(v) => v,
            Err(_) if Player::new_headless(config(), || {}).is_err() => return,
            Err(e) => panic!("no preview for {t}: {e}"),
        };
        eprintln!(
            "preview at {}: {}x{} in {:?}",
            frame.time,
            frame.width,
            frame.height,
            started.elapsed()
        );
        assert_eq!(frame.time, t);
        assert_eq!(frame.width, 320);
        assert_eq!(frame.rgb.len(), (frame.width * frame.height * 3) as usize);
    }
}
