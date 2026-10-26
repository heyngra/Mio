slint::include_modules!();

mod app;
mod browser;
mod display;
mod fmt;
mod gesture;
mod home;
mod icons;
mod input;
mod metrics;
mod nav;
mod onboarding;
mod overlays;
mod status;
mod rows;
mod screen;
mod series;
mod settings;
mod snapshot;
mod theme;
mod tracks;
mod video;
mod wifi_screen;

pub use app::{Deps, RESTART, Remote, refresh, run};
pub use metrics::{Counters, process_cpu_time};
pub use settings::DataState;
