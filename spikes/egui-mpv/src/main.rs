mod metrics;
mod mpv;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use metrics::Counters;
use mpv::{Event, NativeDisplay, ObserveKind, Player, Value};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

static EXIT_CODE: AtomicI32 = AtomicI32::new(0);
const ONE_PASS: Duration = Duration::from_nanos(1);
const OVERLAY_TIMEOUT: Duration = Duration::from_secs(3);
const FIRST_FRAME_LIMIT: Duration = Duration::from_secs(120);
const QUIET_FOR: Duration = Duration::from_secs(2);
const QUIET_LIMIT: Duration = Duration::from_secs(90);

#[derive(Clone)]
struct Args {
    input: String,
    selftest: bool,
    mute: bool,
    stats: bool,
    looping: bool,
    hwdec: String,
    expect_hwdec: Option<String>,
    expect_rate: bool,
    slow: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        input: String::new(),
        selftest: false,
        mute: false,
        stats: false,
        looping: false,
        hwdec: "auto-safe".into(),
        expect_hwdec: None,
        expect_rate: false,
        slow: false,
    };
    let mut fps = 60u32;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--selftest" => args.selftest = true,
            "--mute" => args.mute = true,
            "--stats" => args.stats = true,
            "--loop" => args.looping = true,
            "--expect-hwdec" => args.expect_hwdec = it.next(),
            "--expect-rate" => args.expect_rate = true,
            "--slow" => args.slow = true,
            "--fps" => fps = it.next().and_then(|v| v.parse().ok()).unwrap_or(fps),
            "--hwdec" => args.hwdec = it.next().unwrap_or(args.hwdec),
            _ => args.input = a,
        }
    }
    if args.input.is_empty() {
        args.input = format!("av://lavfi:testsrc2=size=1920x1080:rate={fps}");
    }
    args
}

#[derive(Default)]
struct PlaybackState {
    position: f64,
    duration: f64,
    paused: bool,
    loaded: bool,
    error: Option<String>,
}

struct App {
    player: Arc<Player>,
    counters: Arc<Counters>,
    state: Arc<Mutex<PlaybackState>>,
    overlay_until: Option<Instant>,
    show_stats: bool,
    stats_window: (Instant, u64, f64),
    last_pointer: Option<egui::Pos2>,
    trace_repaints: bool,
    frame_pending: Arc<AtomicBool>,
    events_pending: Arc<AtomicBool>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, args: &Args) -> anyhow::Result<(Self, Arc<Counters>)> {
        let player = Arc::new(Player::new()?);
        let counters = Arc::new(Counters::default());
        let state = Arc::new(Mutex::new(PlaybackState::default()));

        player.set_option("vo", "libmpv")?;
        player.set_option("hwdec", &args.hwdec)?;
        player.set_option("video-sync", "display-resample")?;
        player.set_option("keep-open", "yes")?;
        player.set_option("terminal", "no")?;
        player.set_option("input-default-bindings", "no")?;
        player.set_option("osc", "no")?;
        if args.mute {
            player.set_option("ao", "null")?;
        }
        if args.selftest || args.looping {
            player.set_option("loop-file", "inf")?;
        }
        player.initialize()?;

        let egui_ctx = cc.egui_ctx.clone();
        let events_pending = Arc::new(AtomicBool::new(false));
        let ep = events_pending.clone();
        player.set_wakeup_callback(move || {
            if !ep.swap(true, Ordering::AcqRel) {
                egui_ctx.request_repaint_after(ONE_PASS);
            }
        });

        let get_proc = cc.get_proc_address.clone().ok_or_else(|| anyhow::anyhow!("no GL get_proc_address"))?;
        let egui_ctx = cc.egui_ctx.clone();
        let c = counters.clone();
        let frame_pending = Arc::new(AtomicBool::new(false));
        let fp = frame_pending.clone();
        let display = native_display(cc);
        player.create_render_context(get_proc, display, move || {
            c.mpv_updates.fetch_add(1, Ordering::Relaxed);
            if !fp.swap(true, Ordering::AcqRel) {
                egui_ctx.request_repaint_after(ONE_PASS);
            }
        })?;

        player.observe("duration", 2, ObserveKind::F64)?;
        player.observe("pause", 3, ObserveKind::Bool)?;
        player.command(&["loadfile", &args.input])?;

        let app = Self {
            player,
            counters: counters.clone(),
            state,
            overlay_until: None,
            show_stats: args.stats,
            stats_window: (Instant::now(), 0, 0.0),
            last_pointer: None,
            trace_repaints: std::env::var_os("SPIKE_TRACE_REPAINTS").is_some(),
            frame_pending,
            events_pending,
        };
        Ok((app, counters))
    }

    fn drain_events(&mut self) {
        self.events_pending.store(false, Ordering::Release);
        let state = &self.state;
        self.player.poll_events(|ev| {
            let mut s = state.lock().unwrap();
            match ev {
                Event::Property { name, value } => match (name.as_str(), value) {
                    ("time-pos", Value::F64(v)) => s.position = v,
                    ("duration", Value::F64(v)) => s.duration = v,
                    ("pause", Value::Bool(v)) => s.paused = v,
                    _ => {}
                },
                Event::FileLoaded => s.loaded = true,
                Event::EndFile { error: Some(e) } => s.error = Some(e),
                Event::Log(line) => eprintln!("mpv: {line}"),
                Event::EndFile { error: None } | Event::Shutdown => {}
            }
        });
    }

    fn poke_overlay(&mut self, ctx: &egui::Context) {
        self.overlay_until = Some(Instant::now() + OVERLAY_TIMEOUT);
        ctx.request_repaint_after(OVERLAY_TIMEOUT);
    }

    fn handle_input(&mut self, ui: &egui::Ui) {
        let ctx = ui.ctx().clone();
        let (moved, keys) = ui.input(|i| {
            let pos = i.pointer.latest_pos();
            let moved = pos != self.last_pointer || i.pointer.any_down() || i.any_touches();
            self.last_pointer = pos;
            let key = |k| i.key_pressed(k);
            (
                moved,
                [
                    key(egui::Key::Space),
                    key(egui::Key::ArrowLeft),
                    key(egui::Key::ArrowRight),
                    key(egui::Key::F11),
                    key(egui::Key::I),
                    key(egui::Key::Escape) || key(egui::Key::Q),
                ],
            )
        });
        let any_key = keys.iter().any(|k| *k);
        if moved || any_key {
            self.poke_overlay(&ctx);
        }
        let [space, left, right, f11, stats, quit] = keys;
        if space {
            let _ = self.player.command(&["cycle", "pause"]);
        }
        if left {
            let _ = self.player.command(&["seek", "-5", "relative"]);
        }
        if right {
            let _ = self.player.command(&["seek", "5", "relative"]);
        }
        if f11 {
            let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        }
        if stats {
            self.show_stats = !self.show_stats;
        }
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn paint_video(&self, ui: &egui::Ui) {
        let player = self.player.clone();
        let counters = self.counters.clone();
        let frame_pending = self.frame_pending.clone();
        let rect = ui.max_rect();
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            let [w, h] = info.screen_size_px;
            let fbo = painter.intermediate_fbo().map(|f| f.0.get() as i32).unwrap_or(0);
            frame_pending.store(false, Ordering::Release);
            player.render(fbo, w as i32, h as i32);
            counters.video_draws.fetch_add(1, Ordering::Relaxed);
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(callback) });
    }

    fn overlay(&mut self, ui: &egui::Ui) {
        let visible = self.overlay_until.is_some_and(|t| t > Instant::now());
        if !visible {
            self.overlay_until = None;
        }
        if visible {
            let (mut pos, dur, paused) = {
                let mut s = self.state.lock().unwrap();
                if let Some(p) = self.player.get_f64("time-pos") {
                    s.position = p;
                }
                (s.position, s.duration.max(0.1), s.paused)
            };
            egui::Area::new(ui.scope_id().with("controls"))
                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -16.0])
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button(if paused { "▶" } else { "⏸" }).clicked() {
                                let _ = self.player.command(&["cycle", "pause"]);
                            }
                            ui.label(format!("{} / {}", fmt_time(pos), fmt_time(dur)));
                            ui.spacing_mut().slider_width = (ui.ctx().content_rect().width() * 0.5).max(100.0);
                            let slider = ui.add(egui::Slider::new(&mut pos, 0.0..=dur).show_value(false));
                            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                                let _ = self.player.command(&["seek", &pos.to_string(), "absolute"]);
                            }
                        });
                    });
                });
        }
        if self.show_stats {
            self.stats(ui);
        }
    }

    fn stats(&mut self, ui: &egui::Ui) {
        let draws = self.counters.video_draws.load(Ordering::Relaxed);
        let (t0, d0, fps) = self.stats_window;
        if t0.elapsed() >= Duration::from_secs(1) {
            let rate = (draws - d0) as f64 / t0.elapsed().as_secs_f64();
            self.stats_window = (Instant::now(), draws, rate);
        }
        let text = format!(
            "draw {:.1} fps | video {} fps | display {} Hz | hwdec {} | ui passes {} | mpv updates {}",
            fps,
            self.player.get_f64("container-fps").map_or("?".into(), |v| format!("{v:.2}")),
            self.player.get_f64("display-fps").map_or("?".into(), |v| format!("{v:.2}")),
            self.player.get_string("hwdec-current").unwrap_or_default(),
            self.counters.ui_passes.load(Ordering::Relaxed),
            self.counters.mpv_updates.load(Ordering::Relaxed),
        );
        egui::Area::new(ui.scope_id().with("stats")).anchor(egui::Align2::LEFT_TOP, [8.0, 8.0]).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| ui.monospace(text));
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.counters.ui_passes.fetch_add(1, Ordering::Relaxed);
        if self.trace_repaints {
            eprintln!("repaint causes: {:?}", ui.ctx().repaint_causes());
        }
        self.drain_events();
        self.handle_input(ui);
        self.paint_video(ui);
        self.overlay(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.player.destroy_render_context();
    }
}

fn native_display(cc: &eframe::CreationContext<'_>) -> NativeDisplay {
    let raw = cc.display_handle().map(|h| h.as_raw());
    let display = match raw {
        Ok(RawDisplayHandle::Wayland(h)) => NativeDisplay::Wayland(h.display.as_ptr()),
        Ok(RawDisplayHandle::Xlib(h)) => h.display.map_or(NativeDisplay::None, |d| NativeDisplay::X11(d.as_ptr())),
        _ => NativeDisplay::None,
    };
    let name = match display {
        NativeDisplay::Wayland(_) => "wayland",
        NativeDisplay::X11(_) => "x11",
        NativeDisplay::None => "none",
    };
    eprintln!("spike: native display handed to mpv: {name}");
    display
}

fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

struct Phase {
    cpu: Duration,
    wall: Duration,
    draws: u64,
    passes: u64,
    mpv_updates: u64,
}

fn measure(counters: &Counters, secs: u64) -> Phase {
    let load = || {
        (
            counters.video_draws.load(Ordering::Relaxed),
            counters.ui_passes.load(Ordering::Relaxed),
            counters.mpv_updates.load(Ordering::Relaxed),
        )
    };
    let (d0, p0, u0) = load();
    let (cpu0, t0) = (metrics::process_cpu_time(), Instant::now());
    std::thread::sleep(Duration::from_secs(secs));
    let (d1, p1, u1) = load();
    Phase {
        cpu: metrics::process_cpu_time() - cpu0,
        wall: t0.elapsed(),
        draws: d1 - d0,
        passes: p1 - p0,
        mpv_updates: u1 - u0,
    }
}

fn wait_quiet(counters: &Counters, quiet_for: Duration, limit: Duration) -> bool {
    let activity = || counters.video_draws.load(Ordering::Relaxed) + counters.ui_passes.load(Ordering::Relaxed);
    let started = Instant::now();
    let (mut last, mut since) = (activity(), Instant::now());
    while started.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(100));
        let now = activity();
        if now != last {
            (last, since) = (now, Instant::now());
        } else if since.elapsed() >= quiet_for {
            return true;
        }
    }
    false
}

fn report(name: &str, p: &Phase) -> f64 {
    let pct = p.cpu.as_secs_f64() / p.wall.as_secs_f64() * 100.0;
    let secs = p.wall.as_secs_f64();
    println!(
        "selftest {name}: cpu={pct:.2}% of one core, video draws={} ({:.1}/s), ui passes={}, mpv updates={}",
        p.draws,
        p.draws as f64 / secs,
        p.passes,
        p.mpv_updates
    );
    pct
}

fn run_selftest(
    args: Args,
    ctx: egui::Context,
    player: Arc<Player>,
    counters: Arc<Counters>,
    state: Arc<Mutex<PlaybackState>>,
) {
    const PHASE_SECS: u64 = 5;
    let started = Instant::now();
    let fail = |msg: &str| {
        eprintln!("selftest FAIL: {msg}");
        EXIT_CODE.store(1, Ordering::SeqCst);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    };
    loop {
        {
            let s = state.lock().unwrap();
            if let Some(e) = &s.error {
                return fail(&format!("mpv could not play the input: {e}"));
            }
            if s.loaded {
                break;
            }
        }
        if started.elapsed() > Duration::from_secs(60) {
            return fail("file did not load within 60 s");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let first_frame = Instant::now();
    let min_draws = if args.slow { 3 } else { 1 };
    while counters.video_draws.load(Ordering::Relaxed) < min_draws {
        if first_frame.elapsed() > FIRST_FRAME_LIMIT {
            return fail(&format!("no video frame drawn within {} s of loading", FIRST_FRAME_LIMIT.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(1));

    let playing = measure(&counters, PHASE_SECS);
    report("playing", &playing);
    let hwdec = player.get_string("hwdec-current").unwrap_or_default();
    let video_fps = player.get_f64("container-fps");
    println!(
        "selftest: hwdec-current={hwdec:?} video-codec={:?} container-fps={video_fps:?} display-fps={:?}",
        player.get_string("video-codec").unwrap_or_default(),
        player.get_f64("display-fps")
    );

    let _ = player.set_property("pause", "yes");
    std::thread::sleep(OVERLAY_TIMEOUT + Duration::from_secs(1));
    if !wait_quiet(&counters, QUIET_FOR, QUIET_LIMIT) && !args.slow {
        return fail(&format!("still repainting {} s after pausing", QUIET_LIMIT.as_secs()));
    }
    let idle = measure(&counters, PHASE_SECS);
    let idle_pct = report("paused-idle", &idle);

    let mut ok = true;
    if playing.draws == 0 && !args.slow {
        eprintln!("selftest FAIL: no video frames were drawn while playing");
        ok = false;
    }
    if (idle.draws != 0 || idle.passes != 0) && !args.slow {
        eprintln!("selftest FAIL: app repainted while paused and idle");
        ok = false;
    }
    if idle_pct >= 1.0 && !args.slow {
        eprintln!("selftest FAIL: idle CPU {idle_pct:.2}% >= 1%");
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
        match video_fps {
            Some(fps) if (draws - fps).abs() <= fps * 0.1 => {}
            other => {
                eprintln!("selftest FAIL: draw rate {draws:.1}/s does not match the video's {other:?} fps");
                ok = false;
            }
        }
    }
    println!("selftest {}", if ok { "PASS" } else { "FAIL" });
    EXIT_CODE.store(!ok as i32, Ordering::SeqCst);
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}

fn main() -> anyhow::Result<ExitCode> {
    if std::env::var_os("RUST_LOG").is_some() {
        env_logger::init();
    }
    let args = parse_args();
    let selftest = args.selftest;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 720.0]).with_title("Anime OS — egui+mpv spike"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let failed = Arc::new(AtomicBool::new(false));
    let failed2 = failed.clone();
    eframe::run_native(
        "animeos-spike-egui-mpv",
        options,
        Box::new(move |cc| {
            let (app, counters) = App::new(cc, &args).inspect_err(|_| failed2.store(true, Ordering::SeqCst))?;
            if selftest {
                let (ctx, player, state) = (cc.egui_ctx.clone(), app.player.clone(), app.state.clone());
                let args = args.clone();
                std::thread::spawn(move || run_selftest(args, ctx, player, counters, state));
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(ExitCode::from(EXIT_CODE.load(Ordering::SeqCst) as u8))
}
