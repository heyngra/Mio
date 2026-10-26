use std::path::{Path, PathBuf};
use std::time::Duration;

use slint::{ComponentHandle, PhysicalSize, Timer, TimerMode};
use slint_interpreter::{Compiler, ComponentInstance};

const SCALE: f32 = 1.25;
const SIZE: PhysicalSize = PhysicalSize::new(1920, 1080);

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(name) = args.next() else {
        eprintln!("usage: preview <name> [out.png]");
        std::process::exit(2);
    };
    let out = args.next().map(PathBuf::from);
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/previews").join(format!("{name}.slint"));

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
    fit(&ui);
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(100), move || {
        if let Some(ui) = weak.upgrade() {
            fit(&ui);
        }
    });

    if let Some(out) = out {
        let weak = ui.as_weak();
        Timer::single_shot(Duration::from_millis(600), move || {
            if let Some(ui) = weak.upgrade() {
                capture(&ui, &out);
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

fn fit(ui: &ComponentInstance) {
    let window = ui.window();
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: SCALE });
    window.set_size(SIZE);
}

fn capture(ui: &ComponentInstance, out: &Path) {
    match ui.window().take_snapshot() {
        Ok(buffer) => {
            let (w, h) = (buffer.width(), buffer.height());
            match animeos_ui::write_png(out, w, h, buffer.as_bytes()) {
                Ok(()) => println!("preview: {} ({w}x{h})", out.display()),
                Err(e) => eprintln!("preview: cannot write {}: {e}", out.display()),
            }
        }
        Err(e) => eprintln!("preview: {e}"),
    }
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
