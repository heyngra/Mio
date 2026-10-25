slint::include_modules!();

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_void};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use animeos_player::{GlResolver, NativeDisplay, Player, PlayerConfig};
use slint::ComponentHandle;

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_RGBA: u32 = 0x1908;
const GL_RGBA8: i32 = 0x8058;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_LINEAR: i32 = 0x2601;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_BINDING: u32 = 0x8CA6;

struct Gl {
    gen_textures: unsafe extern "system" fn(i32, *mut u32),
    delete_textures: unsafe extern "system" fn(i32, *const u32),
    bind_texture: unsafe extern "system" fn(u32, u32),
    tex_image_2d: unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
    tex_parameteri: unsafe extern "system" fn(u32, u32, i32),
    gen_framebuffers: unsafe extern "system" fn(i32, *mut u32),
    delete_framebuffers: unsafe extern "system" fn(i32, *const u32),
    bind_framebuffer: unsafe extern "system" fn(u32, u32),
    framebuffer_texture_2d: unsafe extern "system" fn(u32, u32, u32, u32, i32),
    get_integerv: unsafe extern "system" fn(u32, *mut i32),
    read_pixels: unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
}

fn sym<T: Copy>(get: &dyn Fn(&CStr) -> *const c_void, name: &CStr) -> T {
    let p = get(name);
    assert!(!p.is_null(), "GL function {name:?} missing");
    unsafe { std::mem::transmute_copy::<*const c_void, T>(&p) }
}

impl Gl {
    fn load(get: &dyn Fn(&CStr) -> *const c_void) -> Self {
        Self {
            gen_textures: sym(get, c"glGenTextures"),
            delete_textures: sym(get, c"glDeleteTextures"),
            bind_texture: sym(get, c"glBindTexture"),
            tex_image_2d: sym(get, c"glTexImage2D"),
            tex_parameteri: sym(get, c"glTexParameteri"),
            gen_framebuffers: sym(get, c"glGenFramebuffers"),
            delete_framebuffers: sym(get, c"glDeleteFramebuffers"),
            bind_framebuffer: sym(get, c"glBindFramebuffer"),
            framebuffer_texture_2d: sym(get, c"glFramebufferTexture2D"),
            get_integerv: sym(get, c"glGetIntegerv"),
            read_pixels: sym(get, c"glReadPixels"),
        }
    }
}

struct Target {
    tex: u32,
    fbo: u32,
    w: u32,
    h: u32,
    seq: u64,
}

impl Target {
    fn new(gl: &Gl, w: u32, h: u32) -> Self {
        let (mut tex, mut fbo) = (0u32, 0u32);
        unsafe {
            (gl.gen_textures)(1, &mut tex);
            (gl.bind_texture)(GL_TEXTURE_2D, tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (gl.tex_image_2d)(GL_TEXTURE_2D, 0, GL_RGBA8, w as i32, h as i32, 0, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());
            (gl.gen_framebuffers)(1, &mut fbo);
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, fbo);
            (gl.framebuffer_texture_2d)(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
        }
        Self { tex, fbo, w, h, seq: u64::MAX }
    }

    fn free(&self, gl: &Gl) {
        unsafe {
            (gl.delete_framebuffers)(1, &self.fbo);
            (gl.delete_textures)(1, &self.tex);
        }
    }
}

#[derive(Default)]
struct Counters {
    frames: Cell<u64>,
    overlay_ok: Cell<Option<bool>>,
}

#[derive(Clone, Copy)]
enum Phase {
    Loading,
    Playing(Instant),
    Settle(Instant),
    Idle { start: Instant, frames: u64, cpu: Duration },
    Done,
}

fn process_cpu() -> Duration {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> isize;
            fn GetProcessTimes(h: isize, c: *mut FileTime, e: *mut FileTime, k: *mut FileTime, u: *mut FileTime) -> i32;
        }
        let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        let ticks = |f: &FileTime| ((f.high as u64) << 32 | f.low as u64) as f64 * 100e-9;
        Duration::from_secs_f64(ticks(&k) + ticks(&u))
    }
    #[cfg(not(windows))]
    {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let fields: Vec<&str> = stat.rsplit(')').next().unwrap_or("").split_whitespace().collect();
        let ticks: f64 = fields.get(11).and_then(|v| v.parse().ok()).unwrap_or(0.0)
            + fields.get(12).and_then(|v| v.parse().ok()).unwrap_or(0.0);
        Duration::from_secs_f64(ticks / 100.0)
    }
}

fn wayland_display(ui: &AppWindow) -> Option<*mut c_void> {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    match ui.window().window_handle().display_handle().ok()?.as_raw() {
        RawDisplayHandle::Wayland(handle) => Some(handle.display.as_ptr()),
        _ => None,
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let selftest = args.iter().any(|a| a == "--selftest");
    let file = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("usage: spike-slint-mpv [--selftest] FILE"))?;

    let ui = AppWindow::new()?;
    let weak = ui.as_weak();
    let wakes = Arc::new(AtomicU64::new(0));
    let wakes_w = wakes.clone();
    let wake = move || {
        wakes_w.fetch_add(1, Ordering::Relaxed);
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().request_redraw();
            }
        });
    };
    let player = Rc::new(Player::new(PlayerConfig::default(), wake)?);
    let counters = Rc::new(Counters::default());
    let phase = Rc::new(RefCell::new(Phase::Loading));

    {
        let player = player.clone();
        let counters = counters.clone();
        let wakes = wakes.clone();
        let ui_weak = ui.as_weak();
        let mut gl: Option<Gl> = None;
        let mut target: Option<Target> = None;
        let mut loaded = false;
        ui.window().set_rendering_notifier(move |state, api| {
            use slint::RenderingState as S;
            match state {
                S::RenderingSetup => {
                    let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                        eprintln!("not an OpenGL renderer");
                        std::process::exit(2);
                    };
                    let loader: &dyn Fn(&CStr) -> *const c_void = get_proc_address;
                    let funcs = Gl::load(loader);
                    let borrowed = loader as *const (dyn Fn(&CStr) -> *const c_void + '_);
                    let ptr: *const (dyn Fn(&CStr) -> *const c_void + 'static) = unsafe { std::mem::transmute(borrowed) };
                    struct Resolve(*const (dyn Fn(&CStr) -> *const c_void + 'static));
                    unsafe impl Send for Resolve {}
                    unsafe impl Sync for Resolve {}
                    let resolve = Arc::new(Resolve(ptr));
                    let resolver: GlResolver = Arc::new(move |name: &CStr| unsafe { (*resolve.0)(name) });
                    let display = ui_weak.upgrade().and_then(|ui| wayland_display(&ui)).map_or(NativeDisplay::None, NativeDisplay::Wayland);
                    if let Err(e) = player.create_render_context(resolver, display) {
                        eprintln!("render context: {e:#}");
                        std::process::exit(2);
                    }
                    gl = Some(funcs);
                    println!("[gl] render context created (FBO variant)");
                }
                S::BeforeRendering => {
                    let (Some(ui), Some(gl)) = (ui_weak.upgrade(), gl.as_ref()) else { return };
                    if !loaded {
                        loaded = true;
                        if let Err(e) = player.load(&file, 0.0) {
                            eprintln!("load: {e:#}");
                            std::process::exit(2);
                        }
                    }
                    let size = ui.window().size();
                    if target.as_ref().is_none_or(|t| (t.w, t.h) != (size.width, size.height)) {
                        if let Some(old) = target.take() {
                            old.free(gl);
                        }
                        let t = Target::new(gl, size.width, size.height);
                        let image = unsafe {
                            slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(
                                NonZeroU32::new(t.tex).expect("texture id"),
                                [size.width, size.height].into(),
                            )
                            .build()
                        };
                        ui.set_video(image);
                        target = Some(t);
                    }
                    let t = target.as_mut().expect("target");
                    let seq = wakes.load(Ordering::Relaxed);
                    if t.seq != seq {
                        t.seq = seq;
                        let mut saved = 0i32;
                        unsafe { (gl.get_integerv)(GL_FRAMEBUFFER_BINDING, &mut saved) };
                        player.render(t.fbo as i32, t.w as i32, t.h as i32);
                        unsafe { (gl.bind_framebuffer)(GL_FRAMEBUFFER, saved as u32) };
                        counters.frames.set(counters.frames.get() + 1);
                    }
                }
                S::AfterRendering => {
                    let (Some(ui), Some(gl)) = (ui_weak.upgrade(), gl.as_ref()) else { return };
                    if counters.overlay_ok.get().is_some() || player.position().is_none_or(|p| p < 2.0) {
                        return;
                    }
                    let size = ui.window().size();
                    let (w, h) = (size.width as i32, size.height as i32);
                    let scale = ui.window().scale_factor() as i32;
                    let mut overlay = [0u8; 4];
                    let mut video = [0u8; 4];
                    unsafe {
                        (gl.read_pixels)(540 * scale, h - 110 * scale, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, overlay.as_mut_ptr() as *mut c_void);
                        (gl.read_pixels)(w / 2, h / 2, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, video.as_mut_ptr() as *mut c_void);
                    }
                    let red = overlay[0] > 200 && overlay[1] < 40 && overlay[2] < 40;
                    counters.overlay_ok.set(Some(red));
                    println!("[readback] overlay pixel {overlay:?} (red = UI on top), video centre {video:?}");
                }
                S::RenderingTeardown => {
                    player.destroy_render_context();
                    if let (Some(t), Some(gl)) = (target.take(), gl.as_ref()) {
                        t.free(gl);
                    }
                }
                _ => {}
            }
        })?;
    }

    let started = Instant::now();
    let wakes_t = wakes.clone();
    let timer = slint::Timer::default();
    let ui_weak = ui.as_weak();
    let player_t = player.clone();
    let counters_t = counters.clone();
    let phase_t = phase.clone();
    let mut last_frames = 0u64;
    let mut last_print = Instant::now();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
        let Some(ui) = ui_weak.upgrade() else { return };
        let frames = counters_t.frames.get();
        let now = Instant::now();
        if now.duration_since(last_print) >= Duration::from_secs(1) {
            let rate = (frames - last_frames) as f64 / now.duration_since(last_print).as_secs_f64();
            println!(
                "[stats] t={:.1}s frames/s={rate:.1} wakes_total={} cpu_total={:.2}s hwdec={} container_fps={:?}",
                started.elapsed().as_secs_f64(),
                wakes_t.load(Ordering::Relaxed),
                process_cpu().as_secs_f64(),
                player_t.hwdec_current().unwrap_or_else(|| "none".into()),
                player_t.container_fps()
            );
            last_frames = frames;
            last_print = now;
        }
        if !selftest {
            return;
        }
        let next = match *phase_t.borrow() {
            Phase::Loading if player_t.position().is_some() => Some(Phase::Playing(now)),
            Phase::Playing(t) if now.duration_since(t) >= Duration::from_secs(6) => {
                player_t.set_pause(true);
                Some(Phase::Settle(now))
            }
            Phase::Settle(t) if now.duration_since(t) >= Duration::from_secs(1) => {
                Some(Phase::Idle { start: now, frames, cpu: process_cpu() })
            }
            Phase::Idle { start, frames: f0, cpu: c0 } if now.duration_since(start) >= Duration::from_secs(5) => {
                let idle_frames = frames - f0;
                let cpu = (process_cpu() - c0).as_secs_f64() / 5.0 * 100.0;
                let overlay_ok = counters_t.overlay_ok.get() == Some(true);
                let pass = idle_frames == 0 && cpu < 1.0 && overlay_ok;
                let verdict = if pass { "PASS" } else { "FAIL" };
                let hwdec = player_t.hwdec_current().unwrap_or_else(|| "none".into());
                println!("[selftest] idle 5s: mpv frames={idle_frames} cpu={cpu:.2}% of one core");
                println!("[selftest] overlay_on_top={overlay_ok} hwdec={hwdec} result={verdict}");
                ui.set_status_text(
                    format!(
                        "SELFTEST {verdict}\nidle 5 s: {idle_frames} mpv frames, {cpu:.2}% CPU\nhwdec {hwdec}, overlay on top: {}",
                        if overlay_ok { "yes" } else { "no" }
                    )
                    .into(),
                );
                Some(Phase::Done)
            }
            _ => None,
        };
        if let Some(n) = next {
            *phase_t.borrow_mut() = n;
        }
    });

    ui.run()?;
    Ok(())
}
