use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use mio_ui::{Counters, Remote, process_cpu_time};

use crate::args::Args;

pub static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

const PHASE_SECS: u64 = 5;
const SLOW_PHASE_SECS: u64 = 1;
const HOME_SECS: u64 = 3;
const LOAD_LIMIT: Duration = Duration::from_secs(60);
const SLOW_LOAD_LIMIT: Duration = Duration::from_secs(300);
const FIRST_FRAME_LIMIT: Duration = Duration::from_secs(120);
const AFTER_PAUSE: Duration = Duration::from_secs(4);
const QUIET_FOR: Duration = Duration::from_secs(2);
const SLOW_QUIET_FOR: Duration = Duration::from_secs(1);
const QUIET_LIMIT: Duration = Duration::from_secs(90);
const IDLE_CPU_LIMIT: f64 = 1.0;

struct Phase {
    cpu: Duration,
    wall: Duration,
    draws: u64,
    passes: u64,
}

fn measure(counters: &Counters, secs: u64, label: &str) -> Phase {
    let load = || {
        (
            counters.video_draws.load(Ordering::Relaxed),
            counters.ui_passes.load(Ordering::Relaxed),
        )
    };
    let (d0, p0) = load();
    let (cpu0, t0) = (process_cpu_time(), Instant::now());
    let mut per_second = Vec::new();
    let mut last = d0;
    for _ in 0..secs {
        std::thread::sleep(Duration::from_secs(1));
        let now = load().0;
        per_second.push(now - last);
        last = now;
    }
    let (d1, p1) = load();
    println!("selftest: {label} draws per second {per_second:?}");
    Phase {
        cpu: process_cpu_time() - cpu0,
        wall: t0.elapsed(),
        draws: d1 - d0,
        passes: p1 - p0,
    }
}

fn cpu_percent(p: &Phase) -> f64 {
    p.cpu.as_secs_f64() / p.wall.as_secs_f64() * 100.0
}

fn report(name: &str, p: &Phase) -> f64 {
    let pct = cpu_percent(p);
    let secs = p.wall.as_secs_f64();
    println!(
        "selftest {name}: cpu={pct:.2}% of one core, video draws={} ({:.1}/s), ui passes={}",
        p.draws,
        p.draws as f64 / secs,
        p.passes,
    );
    pct
}

const BUSY_CPU_PER_POLL: Duration = Duration::from_millis(5);

fn wait_quiet(counters: &Counters, quiet_for: Duration, limit: Duration) -> bool {
    let activity = || {
        counters.video_draws.load(Ordering::Relaxed) + counters.ui_passes.load(Ordering::Relaxed)
    };
    let started = Instant::now();
    let (mut last, mut since) = (activity(), Instant::now());
    let mut last_cpu = process_cpu_time();
    while started.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(100));
        let now = activity();
        let cpu = process_cpu_time();
        let busy = cpu.saturating_sub(last_cpu) > BUSY_CPU_PER_POLL;
        last_cpu = cpu;
        if now != last || busy {
            (last, since) = (now, Instant::now());
        } else if since.elapsed() >= quiet_for {
            return true;
        }
    }
    false
}

pub fn run(args: Args, remote: Remote, input: Option<PathBuf>) {
    let fail = |msg: &str| {
        eprintln!("selftest FAIL: {msg}");
        EXIT_CODE.store(1, Ordering::SeqCst);
        remote.close();
    };
    let Some(input) = input else {
        return fail("--selftest needs a video file");
    };
    let t0 = Instant::now();
    let counters = remote.counters.clone();
    let mut ok = true;

    let (home_secs, phase_secs, quiet_for) = if args.slow {
        (SLOW_PHASE_SECS, SLOW_PHASE_SECS, SLOW_QUIET_FOR)
    } else {
        (HOME_SECS, PHASE_SECS, QUIET_FOR)
    };

    if !wait_quiet(&counters, quiet_for, QUIET_LIMIT) {
        return fail("the home screen never went idle");
    }
    let home = measure(&counters, home_secs, "home");
    let home_pct = report("home-idle", &home);
    if (home.passes != 0 || home_pct >= IDLE_CPU_LIMIT) && !args.slow {
        eprintln!(
            "selftest FAIL: the home screen is not idle (ui passes {}, cpu {home_pct:.2}%)",
            home.passes
        );
        ok = false;
    }

    println!(
        "selftest: step opening the file (+{:.1}s)",
        t0.elapsed().as_secs_f64()
    );
    remote.open(input);
    let started = Instant::now();
    loop {
        let st = remote.player.state();
        let (loaded, error) = (st.loaded, st.error.clone());
        if let Some(e) = error {
            return fail(&format!("mpv could not play the input: {e}"));
        }
        if loaded {
            break;
        }
        if started.elapsed()
            > if args.slow {
                SLOW_LOAD_LIMIT
            } else {
                LOAD_LIMIT
            }
        {
            return fail(&format!(
                "file did not load within {} s",
                LOAD_LIMIT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    {
        let st = remote.player.state();
        println!(
            "selftest: tracks audio={} sub={} chapters={} opening={:?}",
            st.audio_tracks.len(),
            st.sub_tracks.len(),
            st.chapters.len(),
            mio_core::chapters::opening(&st.chapters).map(|c| c.title.clone())
        );
    }
    println!(
        "selftest: step file loaded (+{:.1}s)",
        t0.elapsed().as_secs_f64()
    );
    let first_frame = Instant::now();
    let min_draws = if args.slow { 3 } else { 1 };
    while counters.video_draws.load(Ordering::Relaxed) < min_draws {
        if first_frame.elapsed() > FIRST_FRAME_LIMIT {
            return fail(&format!(
                "no video frame drawn within {} s of loading",
                FIRST_FRAME_LIMIT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(1));

    println!(
        "selftest: step frames are being drawn (+{:.1}s)",
        t0.elapsed().as_secs_f64()
    );
    let playing = measure(&counters, phase_secs, "playing");
    report("playing", &playing);
    let hwdec = remote.player.hwdec_current().unwrap_or_default();
    let video_fps = remote.player.container_fps();
    let display_hz = remote.display_hz();
    println!(
        "selftest: hwdec-current={hwdec:?} container-fps={video_fps:?} display-hz={display_hz:?}"
    );

    println!(
        "selftest: step pausing (+{:.1}s)",
        t0.elapsed().as_secs_f64()
    );
    remote.player.set_pause(true);
    std::thread::sleep(AFTER_PAUSE);
    if !args.slow && !wait_quiet(&counters, QUIET_FOR, QUIET_LIMIT) {
        return fail(&format!(
            "still repainting {} s after pausing",
            QUIET_LIMIT.as_secs()
        ));
    }
    println!(
        "selftest: step measuring idle (+{:.1}s)",
        t0.elapsed().as_secs_f64()
    );
    let paused_before = remote.player.state().paused;
    let idle = measure(&counters, phase_secs, "paused");
    let paused_after = remote.player.state().paused;
    println!(
        "selftest: pause state before={paused_before} after={paused_after} position={:?}",
        remote.player.position()
    );
    let idle_pct = report("paused-idle", &idle);

    if playing.draws == 0 && !args.slow {
        eprintln!("selftest FAIL: no video frames were drawn while playing");
        ok = false;
    }
    if (idle.draws != 0 || idle.passes != 0) && !args.slow {
        eprintln!("selftest FAIL: app repainted while paused and idle");
        ok = false;
    }
    if idle_pct >= IDLE_CPU_LIMIT && !args.slow {
        eprintln!("selftest FAIL: idle CPU {idle_pct:.2}% >= {IDLE_CPU_LIMIT}%");
        ok = false;
    }
    if let Some(want) = &args.expect_hwdec
        && *want != hwdec
    {
        eprintln!("selftest FAIL: hwdec-current is {hwdec:?}, expected {want:?}");
        ok = false;
    }
    if args.expect_rate {
        let draws = playing.draws as f64 / playing.wall.as_secs_f64();
        let near = |target: f64| (draws - target).abs() <= target * 0.1;
        if !(video_fps.is_some_and(near) || display_hz.is_some_and(near)) {
            eprintln!(
                "selftest FAIL: draw rate {draws:.1}/s matches neither the video's {video_fps:?} fps nor the display's {display_hz:?} Hz"
            );
            ok = false;
        }
    }
    if ok && remote.trial_pending() {
        println!(
            "selftest: step waiting for trial keep (+{:.1}s)",
            t0.elapsed().as_secs_f64()
        );
        let wait = Instant::now();
        while remote.trial_pending() && wait.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    println!("selftest {}", if ok { "PASS" } else { "FAIL" });
    EXIT_CODE.store(!ok as i32, Ordering::SeqCst);
    remote.close();
}
