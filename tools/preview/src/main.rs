use std::path::{Path, PathBuf};
use std::time::Duration;

use slint::{ComponentHandle, PhysicalSize, Timer, TimerMode};
use slint_interpreter::{Compiler, ComponentInstance};

const SCALE: f32 = 1.25;
const SIZE: (u32, u32) = (1920, 1080);

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(name) = args.next() else {
        eprintln!("usage: preview <name> [out.png [WxH@scale]]");
        std::process::exit(2);
    };
    let out = args.next().map(PathBuf::from);
    let (width, height, scale) = match args.next() {
        Some(spec) => parse_spec(&spec).unwrap_or_else(|| {
            eprintln!("preview: the size must look like 1366x768@1, not {spec}");
            std::process::exit(2);
        }),
        None => (SIZE.0, SIZE.1, SCALE),
    };
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("previews")
        .join(format!("{name}.slint"));

    let mut compiler = Compiler::default();
    compiler.set_style("fluent-dark".into());
    let result = spin_on(compiler.build_from_path(&file));
    for d in result.diagnostics() {
        eprintln!("{d}");
    }
    let Some(definition) = result.components().last() else {
        eprintln!("{} has no exported component", file.display());
        std::process::exit(1);
    };
    let ui = definition.create().expect("create the preview component");
    ui.show().expect("show the window");
    fit(&ui, width, height, scale);
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(100), move || {
        if let Some(ui) = weak.upgrade() {
            fit(&ui, width, height, scale);
        }
    });

    if let Some(out) = out {
        let weak = ui.as_weak();
        Timer::single_shot(Duration::from_millis(600), move || {
            let result = weak
                .upgrade()
                .ok_or_else(|| "the preview window closed before capture".to_owned())
                .and_then(|ui| capture(&ui, &out));
            if let Err(e) = result {
                eprintln!("preview: cannot write {}: {e}", out.display());
                std::process::exit(1);
            }
            let _ = slint::quit_event_loop();
        });
        let tick = Timer::default();
        tick.start(TimerMode::Repeated, Duration::from_millis(50), || {});
        slint::run_event_loop().expect("event loop");
    } else {
        slint::run_event_loop().expect("event loop");
    }
}

fn parse_spec(spec: &str) -> Option<(u32, u32, f32)> {
    let (size, scale) = spec.split_once('@')?;
    let (width, height) = size.split_once('x')?;
    let (width, height, scale) = (
        width.parse().ok()?,
        height.parse().ok()?,
        scale.parse::<f32>().ok()?,
    );
    (width > 0 && height > 0 && scale.is_finite() && scale > 0.0).then_some((width, height, scale))
}

fn fit(ui: &ComponentInstance, width: u32, height: u32, scale: f32) {
    let window = ui.window();
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.set_size(PhysicalSize::new(width, height));
}

fn capture(ui: &ComponentInstance, out: &Path) -> Result<(), String> {
    let buffer = ui.window().take_snapshot().map_err(|e| e.to_string())?;
    let (w, h) = (buffer.width(), buffer.height());
    mio_ui::write_png(out, w, h, buffer.as_bytes()).map_err(|e| e.to_string())?;
    println!("preview: {} ({w}x{h})", out.display());
    Ok(())
}

fn spin_on<F: std::future::Future>(f: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}
