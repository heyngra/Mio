use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{MatchRule, interface};

use crate::Cancel;
use crate::dbus::{self, Managed, flag, string};

use super::{Device, Event, OnEvent, Scan, Snapshot, address_of, kind_of, pin_for, roles};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const AGENT_PATH: &str = "/mio/agent";

static PAIRING: Mutex<Option<String>> = Mutex::new(None);
static ANSWER: Mutex<Answer> = Mutex::new(Answer::Idle);
const ENTRY_WAIT: Duration = Duration::from_secs(55);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Idle,
    Waiting,
    Given(u32),
    Refused,
}

fn answer() -> std::sync::MutexGuard<'static, Answer> {
    ANSWER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn answer_passkey(passkey: Option<u32>) {
    let mut answer = answer();
    if *answer == Answer::Waiting {
        *answer = passkey
            .filter(|p| *p <= 999_999)
            .map_or(Answer::Refused, Answer::Given);
    }
}

fn pairing_with(address: Option<String>) {
    *PAIRING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = address;
}

fn pairing(device: &OwnedObjectPath) -> bool {
    let Some(address) = address_of(device.as_str()) else {
        return false;
    };
    PAIRING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case(&address))
}

fn only_while_pairing(device: &OwnedObjectPath) -> Result<(), AgentError> {
    if pairing(device) {
        Ok(())
    } else {
        Err(AgentError::Rejected("not pairing this device".into()))
    }
}

pub struct Handle {
    conn: Connection,
    on_event: Arc<OnEvent>,
    discovering: Arc<Mutex<Option<Scan>>>,
    cancel: Cancel,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
}

struct Agent {
    on_event: Arc<OnEvent>,
    latest: Arc<Mutex<Snapshot>>,
}

fn random() -> u32 {
    use std::io::Read;
    let mut bytes = [0u8; 4];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if read.is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        return nanos ^ std::process::id().rotate_left(16);
    }
    u32::from_le_bytes(bytes)
}

impl Agent {
    fn keyboard(&self, address: &str) -> bool {
        self.latest.lock().is_ok_and(|snap| {
            snap.devices
                .iter()
                .any(|d| d.keyboard && d.address.eq_ignore_ascii_case(address))
        })
    }

    fn show(&self, device: &OwnedObjectPath, code: String, typed: Option<u16>) {
        if let Some(address) = address_of(device.as_str()) {
            (self.on_event)(Event::Passkey {
                address,
                code,
                typed,
            });
        }
    }
}

#[interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}

    fn request_pin_code(&self, device: OwnedObjectPath) -> Result<String, AgentError> {
        only_while_pairing(&device)?;
        let keyboard = address_of(device.as_str()).is_some_and(|a| self.keyboard(&a));
        let pin = pin_for(keyboard, random());
        if keyboard {
            self.show(&device, pin.clone(), None);
        }
        Ok(pin)
    }

    fn display_pin_code(&self, device: OwnedObjectPath, pincode: String) -> Result<(), AgentError> {
        only_while_pairing(&device)?;
        self.show(&device, pincode, None);
        Ok(())
    }

    async fn request_passkey(&self, device: OwnedObjectPath) -> Result<u32, AgentError> {
        only_while_pairing(&device)?;
        let address = address_of(device.as_str()).ok_or(AgentError::Rejected("unknown".into()))?;
        *answer() = Answer::Waiting;
        (self.on_event)(Event::PasskeyAsked(address));
        let started = Instant::now();
        loop {
            let now = *answer();
            match now {
                Answer::Given(passkey) => {
                    *answer() = Answer::Idle;
                    return Ok(passkey);
                }
                Answer::Refused | Answer::Idle => break,
                Answer::Waiting if started.elapsed() > ENTRY_WAIT || !pairing(&device) => {
                    break;
                }
                Answer::Waiting => {
                    async_io::Timer::after(Duration::from_millis(100)).await;
                }
            }
        }
        *answer() = Answer::Idle;
        (self.on_event)(Event::PasskeyDone);
        Err(AgentError::Rejected("no passkey".into()))
    }

    fn display_passkey(&self, device: OwnedObjectPath, passkey: u32, entered: u16) {
        if pairing(&device) {
            self.show(&device, format!("{passkey:06}"), Some(entered));
        }
    }

    fn request_confirmation(
        &self,
        _device: OwnedObjectPath,
        _passkey: u32,
    ) -> Result<(), AgentError> {
        Err(AgentError::Rejected("numbers are not compared".into()))
    }

    fn request_authorization(&self, device: OwnedObjectPath) -> Result<(), AgentError> {
        only_while_pairing(&device)
    }

    fn authorize_service(&self, device: OwnedObjectPath, _uuid: String) -> Result<(), AgentError> {
        only_while_pairing(&device)
    }

    fn cancel(&self) {
        {
            let mut answer = answer();
            if *answer == Answer::Waiting {
                *answer = Answer::Refused;
            }
        }
        (self.on_event)(Event::PasskeyDone);
    }
}

fn managed(conn: &Connection) -> zbus::Result<Managed> {
    crate::dbus::managed(conn, SERVICE)
}

fn adapter_path(m: &Managed) -> Option<OwnedObjectPath> {
    let mut paths: Vec<&OwnedObjectPath> = m
        .iter()
        .filter(|(_, i)| i.contains_key(ADAPTER))
        .map(|(p, _)| p)
        .collect();
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    paths.first().map(|p| (*p).clone())
}

fn snapshot(m: &Managed) -> Snapshot {
    let Some(adapter) = adapter_path(m) else {
        return Snapshot::default();
    };
    let a = &m[&adapter][ADAPTER];
    let mut devices: Vec<Device> = m
        .iter()
        .filter(|(p, _)| p.as_str().starts_with(adapter.as_str()))
        .filter_map(|(_, ifaces)| {
            let d = ifaces.get(DEVICE)?;
            let class = d.get("Class").and_then(|v| u32::try_from(v.clone()).ok());
            let icon = string(d, "Icon").unwrap_or_default();
            let uuids: Vec<String> = d
                .get("UUIDs")
                .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
                .unwrap_or_default();
            let appearance = d
                .get("Appearance")
                .and_then(|v| u16::try_from(v.clone()).ok());
            let name = string(d, "Name")?;
            let (audio, pad) = roles(class, &icon, appearance, &uuids);
            let keyboard = !pad && super::is_keyboard(class, &icon, appearance);
            let mouse = !pad && !keyboard && super::is_mouse(class, &icon, appearance);
            Some(Device {
                address: string(d, "Address").unwrap_or_default(),
                name,
                kind: kind_of(class, &icon),
                paired: flag(d, "Paired") || flag(d, "Bonded"),
                connected: flag(d, "Connected"),
                battery: ifaces
                    .get(BATTERY)
                    .and_then(|b| b.get("Percentage"))
                    .and_then(|v| u8::try_from(v.clone()).ok()),
                audio,
                pad,
                keyboard,
                mouse,
            })
        })
        .collect();
    devices.sort_by(|a, b| {
        (a.name.to_lowercase(), &a.address).cmp(&(b.name.to_lowercase(), &b.address))
    });
    Snapshot {
        adapter: Some(string(a, "Address").unwrap_or_default()),
        powered: flag(a, "Powered"),
        discovering: flag(a, "Discovering"),
        devices,
    }
}

fn device_path(conn: &Connection, address: &str) -> Option<OwnedObjectPath> {
    let m = managed(conn).ok()?;
    m.iter()
        .find(|(_, i)| {
            i.get(DEVICE)
                .and_then(|d| string(d, "Address"))
                .is_some_and(|a| a.eq_ignore_ascii_case(address))
        })
        .map(|(p, _)| p.clone())
}

fn connected(d: &Proxy<'_>) -> bool {
    d.get_property::<bool>("Connected").unwrap_or(false)
}

fn wait<T>(
    cancel: &Cancel,
    timeout: Duration,
    tick: Duration,
    check: impl FnMut() -> Option<T>,
) -> Option<T> {
    let waiter = cancel.waiter();
    let _subscription = dbus::subscribe(SERVICE, &waiter);
    waiter.until(timeout, tick, check)
}

pub fn wait_ready(cancel: &Cancel, timeout: Duration) -> bool {
    let Ok(conn) = Connection::system() else {
        return cancel.sleep(timeout);
    };
    wait(cancel, timeout, Duration::from_millis(100), || {
        managed(&conn)
            .ok()
            .and_then(|m| adapter_path(&m))
            .map(|_| ())
    })
    .is_some()
}

fn set_power_after_unblock(
    cancel: &Cancel,
    timeout: Duration,
    mut set_power: impl FnMut() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut result = Ok(());
    cancel
        .waiter()
        .until(timeout, Duration::from_millis(200), || {
            result = set_power();
            result.is_ok().then_some(())
        });
    result
}

fn connect_device(h: &Handle, d: &Proxy<'_>, address: String, after_pairing: bool) {
    const RETRY_WAITS: [Duration; 2] = [Duration::from_millis(400), Duration::from_secs(1)];
    if after_pairing {
        wait(
            &h.cancel,
            Duration::from_secs(3),
            Duration::from_millis(200),
            || match d.get_property::<bool>("ServicesResolved") {
                Ok(false) if connected(d) => None,
                _ => Some(()),
            },
        );
    }
    for attempt in 0..3 {
        if h.cancel.is_cancelled() {
            return;
        }
        if !after_pairing && connected(d) {
            (h.on_event)(Event::ConnectSucceeded(address));
            return;
        }
        match d.call::<_, _, ()>("Connect", &()) {
            Ok(()) => {
                (h.on_event)(Event::ConnectSucceeded(address));
                return;
            }
            Err(e) => {
                let text = e.to_string();
                eprintln!(
                    "mio: bluetooth: connecting {address} (try {}) failed: {text}",
                    attempt + 1
                );
                if text.contains("AlreadyConnected") || (!after_pairing && connected(d)) {
                    (h.on_event)(Event::ConnectSucceeded(address));
                    return;
                }
                if let Some(&pause) = RETRY_WAITS.get(attempt) {
                    if after_pairing {
                        h.cancel.sleep(pause);
                    } else {
                        wait(&h.cancel, pause, Duration::from_millis(200), || {
                            connected(d).then_some(())
                        });
                    }
                }
                if h.cancel.is_cancelled() {
                    return;
                }
            }
        }
    }
    (h.on_event)(Event::ConnectFailed(address));
}

fn register_agent(conn: &Connection, cancel: &Cancel) {
    let Ok(path) = OwnedObjectPath::try_from(AGENT_PATH) else {
        return;
    };
    if let Ok(manager) = Proxy::new(conn, SERVICE, "/org/bluez", "org.bluez.AgentManager1") {
        wait(
            cancel,
            Duration::from_secs(10),
            Duration::from_millis(500),
            || match manager.call::<_, _, ()>("RegisterAgent", &(&path, "KeyboardDisplay")) {
                Ok(()) => {
                    let _: zbus::Result<()> = manager.call("RequestDefaultAgent", &(&path,));
                    eprintln!("mio: bluetooth: agent registered");
                    Some(())
                }
                Err(e) if e.to_string().contains("AlreadyExists") => {
                    let _: zbus::Result<()> = manager.call("RequestDefaultAgent", &(&path,));
                    Some(())
                }
                Err(e) => {
                    eprintln!("mio: bluetooth: cannot register the agent yet: {e}");
                    None
                }
            },
        );
    }
}

fn watch(
    mut conn: Connection,
    on_event: Arc<OnEvent>,
    latest: Arc<Mutex<Snapshot>>,
    cancel: Cancel,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let (dirty_tx, dirty_rx): (Sender<()>, Receiver<()>) = channel();
        let publisher = {
            let conn = conn.clone();
            let on_event = on_event.clone();
            let latest = latest.clone();
            std::thread::Builder::new()
                .name("mio-bt-state".into())
                .spawn(move || publish(conn, dirty_rx, on_event, latest))
                .ok()
        };
        let _ = dirty_tx.send(());
        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(SERVICE)
            .ok()
            .map(|b| b.build());
        if let Some(rule) = rule
            && let Ok(iter) = MessageIterator::for_match_rule(rule, &conn, Some(64))
        {
            backoff = Duration::from_secs(1);
            for msg in iter {
                if cancel.is_cancelled() || msg.is_err() || dirty_tx.send(()).is_err() {
                    break;
                }
            }
        }
        drop(dirty_tx);
        if let Some(handle) = publisher {
            let _ = handle.join();
        }
        if cancel.is_cancelled() {
            return;
        }
        if !cancel.sleep(backoff) {
            return;
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
        if let Ok(fresh) = Connection::system() {
            let agent = Agent {
                on_event: on_event.clone(),
                latest: latest.clone(),
            };
            let _ = fresh.object_server().at(AGENT_PATH, agent);
            register_agent(&fresh, &cancel);
            conn = fresh;
        }
    }
}

fn publish(
    conn: Connection,
    dirty: Receiver<()>,
    on_event: Arc<OnEvent>,
    shared: Arc<Mutex<Snapshot>>,
) {
    let mut last: Option<Snapshot> = None;
    while dirty.recv().is_ok() {
        let latest = Instant::now() + Duration::from_millis(200);
        loop {
            let quiet =
                Duration::from_millis(50).min(latest.saturating_duration_since(Instant::now()));
            match dirty.recv_timeout(quiet) {
                Ok(()) if Instant::now() < latest => continue,
                Ok(()) | Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let snap = managed(&conn).map(|m| snapshot(&m)).unwrap_or_default();
        if last.as_ref() != Some(&snap) {
            last = Some(snap.clone());
            if let Ok(mut copy) = shared.lock() {
                *copy = snap.clone();
            }
            on_event(Event::Changed(snap));
        }
    }
}

impl Handle {
    pub fn start(on_event: OnEvent) -> Option<Handle> {
        let conn = Connection::system().ok()?;
        let on_event = Arc::new(on_event);
        let latest = Arc::new(Mutex::new(Snapshot::default()));
        let agent = Agent {
            on_event: on_event.clone(),
            latest: latest.clone(),
        };
        conn.object_server().at(AGENT_PATH, agent).ok()?;
        let cancel = Cancel::new();
        {
            let conn = conn.clone();
            let on_event = on_event.clone();
            let cancel = cancel.clone();
            std::thread::Builder::new()
                .name("mio-bt".into())
                .spawn(move || {
                    register_agent(&conn, &cancel);
                    watch(conn, on_event, latest, cancel)
                })
                .ok()?;
        }
        Some(Handle {
            conn,
            on_event,
            discovering: Arc::new(Mutex::new(None)),
            cancel,
        })
    }

    fn adapter(&self) -> Option<Proxy<'static>> {
        let path = adapter_path(&managed(&self.conn).ok()?)?;
        Proxy::new(&self.conn, SERVICE, path, ADAPTER).ok()
    }

    fn device(&self, address: &str) -> Option<Proxy<'static>> {
        let path = device_path(&self.conn, address)?;
        Proxy::new(&self.conn, SERVICE, path, DEVICE).ok()
    }

    fn spawn(&self, f: impl FnOnce(&Handle) + Send + 'static) {
        let me = Handle {
            conn: self.conn.clone(),
            on_event: self.on_event.clone(),
            discovering: self.discovering.clone(),
            cancel: self.cancel.clone(),
        };
        std::thread::spawn(move || f(&me));
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        let _ = self.conn.clone().close();
    }

    pub fn power(&self, on: bool, explicit: bool) {
        self.spawn(move |h| {
            let result = (|| -> anyhow::Result<()> {
                let unblocked = on && explicit && crate::rfkill::unblock_bluetooth()?;
                let adapter = h
                    .adapter()
                    .ok_or_else(|| anyhow::anyhow!("No Bluetooth adapter found"))?;
                let set_power = || Ok(adapter.set_property("Powered", on)?);
                if unblocked {
                    set_power_after_unblock(&h.cancel, Duration::from_secs(2), set_power)
                } else {
                    set_power()
                }
            })();
            if let Err(error) = result {
                eprintln!("mio: bluetooth: cannot set the radio: {error:#}");
                if explicit {
                    (h.on_event)(Event::PowerFailed {
                        on,
                        reason: format!("{error:#}"),
                    });
                }
            } else if explicit {
                (h.on_event)(Event::PowerSucceeded);
            }
        });
    }

    fn stop_discovery(&self) {
        let Some(a) = self.adapter() else { return };
        let mut active = self.discovering.lock().unwrap_or_else(|e| e.into_inner());
        if active.take().is_some() || a.get_property::<bool>("Discovering").unwrap_or(false) {
            let _: zbus::Result<()> = a.call("StopDiscovery", &());
        }
    }

    pub fn discover(&self, scan: Option<Scan>) {
        self.spawn(move |h| {
            let Some(a) = h.adapter() else { return };
            let mut active = h.discovering.lock().unwrap_or_else(|e| e.into_inner());
            if *active == scan {
                return;
            }
            if active.take().is_some() || a.get_property::<bool>("Discovering").unwrap_or(false) {
                let _: zbus::Result<()> = a.call("StopDiscovery", &());
            }
            let Some(scan) = scan else { return };
            let transport = match scan {
                Scan::Audio => "bredr",
                Scan::Pads => "auto",
            };
            let mut filter: HashMap<&str, Value> = HashMap::new();
            filter.insert("Transport", Value::from(transport));
            let _: zbus::Result<()> = a.call("SetDiscoveryFilter", &(filter,));
            if a.call::<_, _, ()>("StartDiscovery", &()).is_ok() {
                *active = Some(scan);
            }
        });
    }

    pub fn pair(&self, address: String) {
        self.spawn(move |h| {
            h.stop_discovery();
            let Some(d) = h.device(&address) else {
                (h.on_event)(Event::PairFailed(address));
                return;
            };
            register_agent(&h.conn, &h.cancel);
            pairing_with(Some(address.clone()));
            let paired = d.call::<_, _, ()>("Pair", &());
            let paired = match paired {
                Ok(()) => Ok(()),
                Err(e) if e.to_string().contains("AlreadyExists") => Ok(()),
                Err(e) => Err(e),
            };
            if paired.is_ok() {
                let _ = d.set_property("Trusted", true);
            }
            pairing_with(None);
            if let Err(e) = paired {
                eprintln!("mio: bluetooth: pairing {address} failed: {e}");
                (h.on_event)(Event::PairFailed(address));
                return;
            }
            (h.on_event)(Event::Paired(address.clone()));
            connect_device(h, &d, address, true);
        });
    }

    pub fn cancel_pairing(&self, address: String) {
        self.spawn(move |h| {
            if let Some(d) = h.device(&address) {
                let _: zbus::Result<()> = d.call("CancelPairing", &());
            }
            (h.on_event)(Event::PasskeyDone);
        });
    }

    pub fn connect(&self, address: String) {
        self.spawn(move |h| {
            h.stop_discovery();
            let Some(d) = h.device(&address) else {
                (h.on_event)(Event::ConnectFailed(address));
                return;
            };
            let _ = d.set_property("Trusted", true);
            connect_device(h, &d, address, false);
        });
    }

    pub fn reconnect_all(&self, addresses: Vec<String>) {
        if addresses.is_empty() {
            return;
        }
        self.spawn(move |h| {
            h.stop_discovery();
            for address in addresses {
                if h.cancel.is_cancelled() {
                    return;
                }
                let Some(d) = h.device(&address) else {
                    continue;
                };
                if connected(&d) {
                    continue;
                }
                if let Err(e) = d.call::<_, _, ()>("Connect", &()) {
                    eprintln!("mio: bluetooth: reconnecting {address} failed: {e}");
                }
            }
        });
    }

    pub fn disconnect(&self, address: String) {
        self.spawn(move |h| {
            if let Some(d) = h.device(&address) {
                let _: zbus::Result<()> = d.call("Disconnect", &());
            }
        });
    }

    pub fn forget(&self, address: String) {
        self.spawn(move |h| {
            let (Some(a), Some(path)) = (h.adapter(), device_path(&h.conn, &address)) else {
                return;
            };
            if let Err(e) = a.call::<_, _, ()>("RemoveDevice", &(&path,)) {
                eprintln!("mio: bluetooth: cannot forget {address}: {e}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn power_retries_a_transient_failure_after_unblocking() {
        let mut calls = 0;
        super::set_power_after_unblock(
            &super::Cancel::new(),
            super::Duration::from_secs(2),
            || {
                calls += 1;
                anyhow::ensure!(calls > 1, "BlueZ is still processing the rfkill change");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(calls, 2);
    }

    use super::*;

    #[test]
    fn the_agent_answers_only_for_the_device_being_paired() {
        let path = |p: &str| OwnedObjectPath::try_from(p).unwrap();
        let pad = path("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF");
        let other = path("/org/bluez/hci0/dev_11_22_33_44_55_66");
        assert!(!pairing(&pad));
        pairing_with(Some("aa:bb:cc:dd:ee:ff".into()));
        assert!(pairing(&pad));
        assert!(!pairing(&other));
        pairing_with(None);
        assert!(!pairing(&pad));
    }
}
