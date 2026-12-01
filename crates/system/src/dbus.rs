use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::Waiter;

type Props = HashMap<String, OwnedValue>;
pub(crate) type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

pub(crate) fn string(props: &Props, name: &str) -> Option<String> {
    props
        .get(name)
        .and_then(|v| String::try_from(v.clone()).ok())
}

pub(crate) fn flag(props: &Props, name: &str) -> bool {
    props
        .get(name)
        .and_then(|v| bool::try_from(v.clone()).ok())
        .unwrap_or(false)
}

pub(crate) fn managed(conn: &Connection, service: &str) -> zbus::Result<Managed> {
    Proxy::new(conn, service, "/", "org.freedesktop.DBus.ObjectManager")?
        .call("GetManagedObjects", &())
}

#[derive(Default)]
struct Hub {
    subscribers: Vec<(u64, Sender<()>)>,
    next: u64,
    generation: u64,
    listening: bool,
    conn: Option<Connection>,
}

pub(crate) struct Subscription {
    service: &'static str,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let conn = {
            let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
            let hub = hubs.entry(self.service).or_default();
            hub.subscribers.retain(|(id, _)| *id != self.id);
            if hub.subscribers.is_empty() {
                hub.listening = false;
                hub.conn.take()
            } else {
                None
            }
        };
        if let Some(conn) = conn {
            let _ = conn.close();
        }
    }
}

fn hubs() -> &'static Mutex<HashMap<&'static str, Hub>> {
    static HUBS: OnceLock<Mutex<HashMap<&'static str, Hub>>> = OnceLock::new();
    HUBS.get_or_init(Mutex::default)
}

pub(crate) fn subscribe(service: &'static str, waiter: &Waiter) -> Subscription {
    let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
    let hub = hubs.entry(service).or_default();
    hub.next += 1;
    let id = hub.next;
    hub.subscribers.push((id, waiter.sender()));
    if !hub.listening {
        hub.listening = true;
        hub.generation += 1;
        let generation = hub.generation;
        let started = std::thread::Builder::new()
            .name("dbus-signals".into())
            .spawn(move || listen(service, generation));
        if started.is_err() {
            hub.listening = false;
        }
    }
    Subscription { service, id }
}

fn current(hub: &Hub, generation: u64) -> bool {
    hub.listening && hub.generation == generation
}

fn listen(service: &'static str, generation: u64) {
    let mut backoff = std::time::Duration::from_secs(1);
    loop {
        {
            let hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
            let still_active = hubs
                .get(service)
                .is_some_and(|hub| current(hub, generation) && !hub.subscribers.is_empty());
            if !still_active {
                break;
            }
        }
        let opened = Connection::system().ok().and_then(|conn| {
            let rule = MatchRule::builder()
                .msg_type(MessageType::Signal)
                .sender(service)
                .ok()?
                .build();
            let iter = MessageIterator::for_match_rule(rule, &conn, Some(64)).ok()?;
            Some((conn, iter))
        });
        let iter = opened.and_then(|(conn, iter)| {
            let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
            let hub = hubs.entry(service).or_default();
            current(hub, generation).then(|| {
                hub.conn = Some(conn);
                iter
            })
        });
        if let Some(iter) = iter {
            backoff = std::time::Duration::from_secs(1);
            for msg in iter {
                let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
                let hub = hubs.entry(service).or_default();
                if !current(hub, generation) || msg.is_err() {
                    break;
                }
                for (_, s) in &hub.subscribers {
                    let _ = s.send(());
                }
            }
        }
        let should_retry = {
            let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
            let hub = hubs.entry(service).or_default();
            if hub.generation != generation {
                false
            } else {
                hub.conn = None;
                current(hub, generation) && !hub.subscribers.is_empty()
            }
        };
        if !should_retry {
            break;
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(std::time::Duration::from_secs(30));
    }
    let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
    let hub = hubs.entry(service).or_default();
    if hub.generation == generation {
        hub.listening = false;
        hub.conn = None;
    }
}
