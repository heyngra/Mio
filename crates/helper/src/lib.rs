use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anyhow::{Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub mod tree;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Ctx, Handler, Held, peer_uid, read_frame, serve};

pub const SOCKET: &str = "/run/mio/helper.sock";
pub const ENV: &str = "MIO_HELPER";

pub fn remote() -> bool {
    std::env::var_os(ENV).is_some_and(|v| !v.is_empty())
}

pub fn socket_path() -> PathBuf {
    std::env::var_os(ENV)
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(SOCKET), PathBuf::from)
}

pub fn args<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|e| anyhow::anyhow!("bad helper request: {e}"))
}

pub fn reply<T: Serialize>(value: T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

pub fn call<A: Serialize, R: DeserializeOwned>(op: &str, args: &A) -> Result<R> {
    stream(op, args, None, &mut |_| {})
}

#[cfg(unix)]
pub fn stream<A: Serialize, R: DeserializeOwned>(
    op: &str,
    args: &A,
    stop: Option<&AtomicBool>,
    on_event: &mut dyn FnMut(Value),
) -> Result<R> {
    unix::stream(&socket_path(), op, args, stop, on_event)
}

#[cfg(not(unix))]
pub fn stream<A: Serialize, R: DeserializeOwned>(
    op: &str,
    _args: &A,
    _stop: Option<&AtomicBool>,
    _on_event: &mut dyn FnMut(Value),
) -> Result<R> {
    bail!("the system helper is not available here ({op})")
}

#[cfg(not(unix))]
pub struct Ctx {
    stop: std::sync::Arc<AtomicBool>,
}

#[cfg(not(unix))]
impl Ctx {
    pub fn event(&mut self, _event: impl Serialize) -> bool {
        false
    }

    pub fn stop(&self) -> std::sync::Arc<AtomicBool> {
        self.stop.clone()
    }

    pub fn wait_closed(&self) {}
}

pub fn unknown(op: &str) -> Result<Value> {
    bail!("the system helper does not know {op:?}")
}
