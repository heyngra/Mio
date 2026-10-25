slint::include_modules!();

mod app;
mod browser;
mod display;
mod fmt;
mod gesture;
mod home;
mod input;
mod metrics;
mod nav;
mod rows;
mod screen;
mod series;
mod settings;
mod snapshot;
mod tracks;
mod video;

pub use app::{Deps, Remote, run};
pub use metrics::{Counters, process_cpu_time};
