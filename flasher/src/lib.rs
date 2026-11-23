mod app;
mod elevate;
mod github;
mod job;
mod layout;
mod pick;
#[cfg(feature = "shots")]
mod shots;
mod source;
mod sticks;
mod text;
mod trust;

slint::include_modules!();

pub use app::main;
