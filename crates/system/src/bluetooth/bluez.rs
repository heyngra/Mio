use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::{Message, Type as MessageType};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{MatchRule, interface};

use crate::Cancel;
use crate::dbus::{self, Managed, flag, string};

use super::{
    A2DP_SINK_UUID, Device, Event, OnEvent, Snapshot, address_of, kind_of, pin_for, roles,
};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const AGENT_PATH: &str = "/mio/agent";
const ADVANCED_AUDIO_UUID: &str = "0000110d-0000-1000-8000-00805f9b34fb";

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
    discovery: Arc<Discovery>,
    reconnect: Arc<Mutex<Reconnect>>,
    cancel: Cancel,
}

#[derive(Default)]
struct Discovery {
    requested: AtomicBool,
    refresh: AtomicBool,
    active: Mutex<bool>,
}

#[derive(Default)]
struct Reconnect {
    pending: HashSet<String>,
    suppressed: HashSet<String>,
}

impl Reconnect {
    fn begin(&mut self, address: &str) -> bool {
        !self.is_suppressed(address) && self.pending.insert(address.to_owned())
    }

    fn is_suppressed(&self, address: &str) -> bool {
        self.suppressed.contains(&address.to_ascii_uppercase())
    }

    fn allows_audio(&self, address: &str, bonded: bool, blocked: bool, uuids: &[String]) -> bool {
        bonded && !blocked && reconnect_profile(uuids).is_some() && !self.is_suppressed(address)
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
}

#[derive(Clone)]
struct Agent {
    on_event: Arc<OnEvent>,
    latest: Arc<Mutex<Snapshot>>,
    reconnect: Arc<Mutex<Reconnect>>,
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

    async fn authorize_service(
        &self,
        device: OwnedObjectPath,
        uuid: String,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<(), AgentError> {
        if pairing(&device) {
            return Ok(());
        }
        let denied = || AgentError::Rejected("audio service not authorized".into());
        if !uuid.eq_ignore_ascii_case(ADVANCED_AUDIO_UUID) {
            return Err(denied());
        }
        let address = address_of(device.as_str()).ok_or_else(denied)?;
        let proxy = zbus::Proxy::new(conn, SERVICE, device, DEVICE)
            .await
            .map_err(|_| denied())?;
        let uuids = proxy
            .get_property::<Vec<String>>("UUIDs")
            .await
            .unwrap_or_default();
        let bonded = proxy.get_property::<bool>("Bonded").await.unwrap_or(false);
        let blocked = proxy.get_property::<bool>("Blocked").await.unwrap_or(true);
        if self
            .reconnect
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allows_audio(&address, bonded, blocked, &uuids)
        {
            Ok(())
        } else {
            Err(denied())
        }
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
            let address = string(d, "Address")?;
            let paired = flag(d, "Paired") || flag(d, "Bonded");
            let name = string(d, "Name").or_else(|| {
                paired.then(|| string(d, "Alias").unwrap_or_else(|| address.clone()))
            })?;
            let (audio, pad) = roles(class, &icon, appearance, &uuids);
            let keyboard = !pad && super::is_keyboard(class, &icon, appearance);
            let mouse = !pad && !keyboard && super::is_mouse(class, &icon, appearance);
            Some(Device {
                address,
                name,
                kind: kind_of(class, &icon),
                paired,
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

fn device_path(m: &Managed, address: &str) -> Option<OwnedObjectPath> {
    let adapter = adapter_path(m)?;
    m.iter()
        .find(|(path, i)| {
            path.as_str()
                .rsplit_once('/')
                .is_some_and(|(parent, _)| parent == adapter.as_str())
                && i.get(DEVICE)
                    .and_then(|d| string(d, "Address"))
                    .is_some_and(|a| a.eq_ignore_ascii_case(address))
        })
        .map(|(p, _)| p.clone())
}

fn connected(d: &Proxy<'_>) -> bool {
    d.get_property::<bool>("Connected").unwrap_or(false)
}

fn reconnect_profile(uuids: &[String]) -> Option<&'static str> {
    uuids
        .iter()
        .any(|uuid| uuid.eq_ignore_ascii_case(A2DP_SINK_UUID))
        .then_some(A2DP_SINK_UUID)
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

fn connect_device(h: &Handle, d: &Proxy<'_>, address: String) {
    const RETRY_WAITS: [Duration; 2] = [Duration::from_millis(400), Duration::from_secs(1)];
    for attempt in 0..3 {
        if connected(d) {
            return;
        }
        match d.call::<_, _, ()>("Connect", &()) {
            Ok(()) => return,
            Err(e) => {
                let text = e.to_string();
                eprintln!(
                    "mio: bluetooth: connecting {address} (try {}) failed: {text}",
                    attempt + 1
                );
                if text.contains("AlreadyConnected") || connected(d) {
                    return;
                }
                if let Some(&pause) = RETRY_WAITS.get(attempt) {
                    wait(&h.cancel, pause, Duration::from_millis(200), || {
                        connected(d).then_some(())
                    });
                }
                if h.cancel.is_cancelled() {
                    return;
                }
            }
        }
    }
    if !connected(d) {
        (h.on_event)(Event::ConnectFailed(address));
    }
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

fn state_changed(signal: &Message) -> bool {
    let header = signal.header();
    if header
        .member()
        .is_none_or(|m| m.as_str() != "PropertiesChanged")
    {
        return true;
    }
    let body = signal.body();
    let Ok((interface, changed, invalidated)) =
        body.deserialize::<(&str, HashMap<&str, OwnedValue>, Vec<&str>)>()
    else {
        return true;
    };
    interface != DEVICE
        || changed
            .keys()
            .copied()
            .chain(invalidated)
            .any(|p| !matches!(p, "RSSI" | "TxPower" | "ManufacturerData" | "ServiceData"))
}

fn watch(mut conn: Connection, agent: Agent, cancel: Cancel) {
    let mut backoff = Duration::from_secs(1);
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let (dirty_tx, dirty_rx): (Sender<()>, Receiver<()>) = channel();
        let publisher = {
            let conn = conn.clone();
            let on_event = agent.on_event.clone();
            let latest = agent.latest.clone();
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
                let Ok(msg) = msg else { break };
                if cancel.is_cancelled() || (state_changed(&msg) && dirty_tx.send(()).is_err()) {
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
            let _ = fresh.object_server().at(AGENT_PATH, agent.clone());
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
        let reconnect = Arc::new(Mutex::new(Reconnect::default()));
        let agent = Agent {
            on_event: on_event.clone(),
            latest: Arc::default(),
            reconnect: reconnect.clone(),
        };
        conn.object_server().at(AGENT_PATH, agent.clone()).ok()?;
        let cancel = Cancel::new();
        {
            let conn = conn.clone();
            let cancel = cancel.clone();
            std::thread::Builder::new()
                .name("mio-bt".into())
                .spawn(move || {
                    register_agent(&conn, &cancel);
                    watch(conn, agent, cancel)
                })
                .ok()?;
        }
        Some(Handle {
            conn,
            on_event,
            discovery: Arc::default(),
            reconnect,
            cancel,
        })
    }

    fn adapter(&self) -> Option<Proxy<'static>> {
        let path = adapter_path(&managed(&self.conn).ok()?)?;
        Proxy::new(&self.conn, SERVICE, path, ADAPTER).ok()
    }

    fn device(&self, address: &str) -> Option<Proxy<'static>> {
        let path = device_path(&managed(&self.conn).ok()?, address)?;
        Proxy::new(&self.conn, SERVICE, path, DEVICE).ok()
    }

    fn spawn(&self, f: impl FnOnce(&Handle) + Send + 'static) {
        let me = Handle {
            conn: self.conn.clone(),
            on_event: self.on_event.clone(),
            discovery: self.discovery.clone(),
            reconnect: self.reconnect.clone(),
            cancel: self.cancel.clone(),
        };
        std::thread::spawn(move || f(&me));
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        let _ = self.conn.clone().close();
    }

    pub fn power(&self, on: bool) {
        self.spawn(move |h| {
            if let Some(a) = h.adapter()
                && let Err(e) = a.set_property("Powered", on)
            {
                eprintln!("mio: bluetooth: cannot set the radio: {e}");
            }
        });
    }

    fn stop_discovery(&self) {
        let mut active = self
            .discovery
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if std::mem::take(&mut *active)
            && let Some(a) = self.adapter()
        {
            let _: zbus::Result<()> = a.call("StopDiscovery", &());
        }
    }

    pub fn discover(&self, enabled: bool) {
        self.discovery.requested.store(enabled, Ordering::Relaxed);
        self.sync_discovery();
    }

    pub fn refresh(&self) {
        self.discovery.refresh.store(true, Ordering::Relaxed);
        self.discover(true);
    }

    fn sync_discovery(&self) {
        self.spawn(|h| {
            let mut active = h.discovery.active.lock().unwrap_or_else(|e| e.into_inner());
            let requested = h.discovery.requested.load(Ordering::Relaxed);
            let refresh = h.discovery.refresh.swap(false, Ordering::Relaxed);
            if !requested && !*active {
                return;
            }
            let Some(a) = h.adapter() else {
                *active = false;
                return;
            };
            if !requested {
                *active = false;
                let _: zbus::Result<()> = a.call("StopDiscovery", &());
                return;
            }
            if *active {
                if refresh {
                    let _: zbus::Result<()> = a.call("StopDiscovery", &());
                } else if a.get_property::<bool>("Discovering").unwrap_or(false) {
                    return;
                }
            }
            let filter = HashMap::from([
                ("Transport", Value::from("auto")),
                ("DuplicateData", Value::from(false)),
            ]);
            let _: zbus::Result<()> = a.call("SetDiscoveryFilter", &(filter,));
            *active = a.call::<_, _, ()>("StartDiscovery", &()).is_ok();
        });
    }

    pub fn pair(&self, address: String) {
        self.allow_reconnect(&address);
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
            if !connected(&d) {
                connect_device(h, &d, address);
            }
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
        self.allow_reconnect(&address);
        self.spawn(move |h| {
            h.stop_discovery();
            let Some(d) = h.device(&address) else { return };
            let _ = d.set_property("Trusted", true);
            connect_device(h, &d, address);
        });
    }

    pub fn reconnect_all(&self, addresses: Vec<String>) {
        if addresses.is_empty() {
            return;
        }
        self.spawn(move |h| {
            let mut addresses = addresses;
            {
                let state = h.reconnect_state();
                addresses.retain(|a| !state.pending.contains(a) && !state.is_suppressed(a));
            }
            if addresses.is_empty() || h.cancel.is_cancelled() {
                return;
            }
            let Ok(devices) = managed(&h.conn) else {
                return;
            };
            for address in addresses {
                let Some(path) = device_path(&devices, &address) else {
                    continue;
                };
                if !h.reconnect_state().begin(&address) {
                    continue;
                }
                h.spawn(move |h| {
                    h.reconnect_device(path, &address);
                    h.reconnect_state().pending.remove(&address);
                });
            }
        });
    }

    fn reconnect_device(&self, path: OwnedObjectPath, address: &str) {
        let Ok(d) = Proxy::new(&self.conn, SERVICE, path, DEVICE) else {
            return;
        };
        let paired = d.get_property::<bool>("Paired").unwrap_or(false)
            || d.get_property::<bool>("Bonded").unwrap_or(false);
        if !paired || connected(&d) || d.get_property::<bool>("Blocked").unwrap_or(false) {
            return;
        }
        let uuids = d.get_property::<Vec<String>>("UUIDs").unwrap_or_default();
        if self.cancel.is_cancelled() || self.reconnect_state().is_suppressed(address) {
            return;
        }
        let _: zbus::Result<()> = match reconnect_profile(&uuids) {
            Some(profile) => d.call("ConnectProfile", &(profile,)),
            None => d.call("Connect", &()),
        };
    }

    fn reconnect_state(&self) -> std::sync::MutexGuard<'_, Reconnect> {
        self.reconnect
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn allow_reconnect(&self, address: &str) {
        self.reconnect_state()
            .suppressed
            .remove(&address.to_ascii_uppercase());
    }

    fn suppress_reconnect(&self, address: &str) {
        self.reconnect_state()
            .suppressed
            .insert(address.to_ascii_uppercase());
    }

    pub fn disconnect(&self, address: String) {
        self.suppress_reconnect(&address);
        self.spawn(move |h| {
            if let Some(d) = h.device(&address) {
                let _: zbus::Result<()> = d.call("Disconnect", &());
            }
        });
    }

    pub fn forget(&self, address: String) {
        self.suppress_reconnect(&address);
        self.spawn(move |h| {
            let Ok(devices) = managed(&h.conn) else {
                return;
            };
            let (Some(adapter), Some(path)) =
                (adapter_path(&devices), device_path(&devices, &address))
            else {
                return;
            };
            let Ok(a) = Proxy::new(&h.conn, SERVICE, adapter, ADAPTER) else {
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
    use super::*;

    #[test]
    fn a_slow_reconnect_only_holds_up_the_same_device() {
        let mut state = Reconnect::default();
        assert!(state.begin("headphones"));
        assert!(!state.begin("headphones"));
        assert!(state.begin("gamepad"));
        state.pending.remove("headphones");
        assert!(state.begin("headphones"));
        state.pending.remove("gamepad");
        state.suppressed.insert("GAMEPAD".into());
        assert!(!state.begin("gamepad"));
    }

    #[test]
    fn incoming_audio_requires_a_bonded_unblocked_and_enabled_sink() {
        let mut state = Reconnect::default();
        let uuids = [A2DP_SINK_UUID.to_owned()];
        assert!(state.allows_audio("headphones", true, false, &uuids));
        assert!(!state.allows_audio("headphones", false, false, &uuids));
        assert!(!state.allows_audio("headphones", true, true, &uuids));
        assert!(!state.allows_audio("headphones", true, false, &[]));
        state.suppressed.insert("HEADPHONES".into());
        assert!(!state.allows_audio("headphones", true, false, &uuids));
    }

    #[test]
    fn reconnect_prefers_a2dp_when_the_remote_device_offers_it() {
        let le_audio = "0000184e-0000-1000-8000-00805f9b34fb".to_owned();
        assert_eq!(reconnect_profile(std::slice::from_ref(&le_audio)), None);
        assert_eq!(
            reconnect_profile(&[le_audio, A2DP_SINK_UUID.to_ascii_uppercase()]),
            Some(A2DP_SINK_UUID)
        );
    }

    #[test]
    fn scan_updates_only_refresh_the_snapshot_when_device_state_changes() {
        let changed = HashMap::from([("RSSI", Value::from(-55i16))]);
        let signal = |invalidated: Vec<&str>| {
            Message::signal(
                "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF",
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
            )
            .unwrap()
            .build(&(DEVICE, &changed, invalidated))
            .unwrap()
        };
        assert!(!state_changed(&signal(vec![])));
        assert!(state_changed(&signal(vec!["Connected"])));
    }

    #[test]
    fn a_paired_device_can_reconnect_without_a_reported_name() {
        let address = "AA:BB:CC:DD:EE:FF";
        let adapter = OwnedObjectPath::try_from("/org/bluez/hci0").unwrap();
        let device = OwnedObjectPath::try_from("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF").unwrap();
        let managed = HashMap::from([
            (
                adapter,
                HashMap::from([(ADAPTER.to_owned(), HashMap::new())]),
            ),
            (
                device,
                HashMap::from([(
                    DEVICE.to_owned(),
                    HashMap::from([
                        ("Address".into(), Value::from(address).try_into().unwrap()),
                        ("Paired".into(), OwnedValue::from(true)),
                    ]),
                )]),
            ),
        ]);
        let devices = snapshot(&managed).devices;
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].address, address);
        assert!(devices[0].paired);
    }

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
