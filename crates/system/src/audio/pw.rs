use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::rc::Rc;
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::device::{Device, DeviceChangeMask, DeviceListener};
use pw::metadata::{Metadata, MetadataListener};
use pw::node::{Node, NodeChangeMask, NodeListener};
use pw::spa;
use pw::types::ObjectType;
use spa::param::{ParamInfo, ParamInfoFlags, ParamType};
use spa::pod::deserialize::PodDeserializer;
use spa::pod::serialize::PodSerializer;
use spa::pod::{Object, Pod, Property, Value, ValueArray};
use spa::sys as ss;

use super::{Kind, OnChange, Output, to_cubic, to_linear};

const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);
const RETRY_STABLE: Duration = Duration::from_secs(10);
const DISCONNECTED: i32 = -32;
const PENDING_FOR: Duration = Duration::from_secs(10);

pub enum Cmd {
    Select(String),
    Volume(Option<String>, f32, bool),
}

pub struct Handle {
    tx: pw::channel::Sender<Cmd>,
}

impl Handle {
    pub fn start(on_change: OnChange) -> Option<Handle> {
        let (tx, rx) = pw::channel::channel::<Cmd>();
        std::thread::Builder::new()
            .name("mio-audio".into())
            .spawn(move || run(rx, on_change))
            .ok()?;
        Some(Handle { tx })
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

#[derive(Default, Clone)]
struct Route {
    index: i32,
    name: String,
    description: String,
    available: bool,
    port_type: String,
    devices: Vec<i32>,
    profiles: Vec<i32>,
    product: String,
}

#[derive(Default, Clone)]
struct Profile {
    index: i32,
    priority: i32,
    available: bool,
}

struct Sink {
    name: String,
    description: String,
    device: Option<u32>,
    profile_device: Option<i32>,
    codec: Option<String>,
    volumes: Vec<f32>,
    mute: bool,
    latency_ns: Option<i64>,
    proxy: Node,
    _listener: Option<NodeListener>,
}

struct Dev {
    name: String,
    description: String,
    bus: String,
    form_factor: String,
    routes: Vec<Route>,
    profiles: Vec<Profile>,
    active: HashMap<i32, i32>,
    asked: i32,
    answered: i32,
    levels: HashMap<i32, (Vec<f32>, bool)>,
    proxy: Device,
    _listener: Option<DeviceListener>,
}

#[derive(Default)]
struct State {
    sinks: HashMap<u32, Sink>,
    devices: HashMap<u32, Dev>,
    default_sink: Option<String>,
    metadata: Option<(u32, Metadata, MetadataListener)>,
    last: Option<Vec<Output>>,
    pending: Option<(String, Instant)>,
}

fn run(rx: pw::channel::Receiver<Cmd>, on_change: OnChange) {
    pw::init();
    let on_change: Rc<OnChange> = Rc::new(on_change);
    let mut rx = Some(rx);
    let mut wait = RETRY_MIN;
    loop {
        let started = Instant::now();
        match session(rx.take().expect("receiver"), on_change.clone()) {
            Ok(back) => rx = Some(back),
            Err(e) => {
                eprintln!("mio: audio: {e}");
                return;
            }
        }
        wait = if started.elapsed() > RETRY_STABLE {
            RETRY_MIN
        } else {
            (wait * 2).min(RETRY_MAX)
        };
        std::thread::sleep(wait);
    }
}

fn session(
    rx: pw::channel::Receiver<Cmd>,
    on_change: Rc<OnChange>,
) -> Result<pw::channel::Receiver<Cmd>, pw::Error> {
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = match context.connect_rc(None) {
        Ok(core) => core,
        Err(_) => return Ok(rx),
    };
    let registry = core.get_registry_rc()?;
    let state = Rc::new(RefCell::new(State::default()));
    let emit: Rc<dyn Fn()> = {
        let state = state.clone();
        Rc::new(move || {
            finish_pending(&mut state.borrow_mut());
            let outputs = outputs(&state.borrow());
            let mut s = state.borrow_mut();
            if s.last.as_ref() != Some(&outputs) {
                s.last = Some(outputs.clone());
                drop(s);
                on_change(outputs);
            }
        })
    };

    let lost = main_loop.downgrade();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _seq, res, message| {
            if id == 0 && res == DISCONNECTED {
                eprintln!("mio: audio: core error: {message}");
                if let Some(l) = lost.upgrade() {
                    l.quit();
                }
            }
        })
        .register();

    let registry_weak = registry.downgrade();
    let st = state.clone();
    let em = emit.clone();
    let _registry_listener = registry
        .add_listener_local()
        .global(move |obj| {
            let Some(registry) = registry_weak.upgrade() else {
                return;
            };
            let props = obj.props;
            match obj.type_ {
                ObjectType::Node => {
                    if props.and_then(|p| p.get("media.class")) != Some("Audio/Sink") {
                        return;
                    }
                    let Ok(node) = registry.bind::<Node, _>(obj) else {
                        return;
                    };
                    let id = obj.id;
                    let (s1, e1) = (st.clone(), em.clone());
                    let (s2, e2) = (st.clone(), em.clone());
                    let listener = node
                        .add_listener_local()
                        .info(move |info| {
                            if info.change_mask().contains(NodeChangeMask::PARAMS)
                                && let Some(sink) = s1.borrow().sinks.get(&id)
                            {
                                for t in readable(info.params(), NODE_PARAMS) {
                                    sink.proxy.enum_params(0, Some(t), 0, u32::MAX);
                                }
                            }
                            if !info.change_mask().contains(NodeChangeMask::PROPS) {
                                return;
                            }
                            if let Some(p) = info.props() {
                                if let Some(sink) = s1.borrow_mut().sinks.get_mut(&id) {
                                    if let Some(v) = p.get("node.name") {
                                        sink.name = v.to_owned();
                                    }
                                    if let Some(v) =
                                        p.get("node.description").or_else(|| p.get("node.nick"))
                                    {
                                        sink.description = v.to_owned();
                                    }
                                    if let Some(v) = p.get("device.id").and_then(|v| v.parse().ok())
                                    {
                                        sink.device = Some(v);
                                    }
                                    if let Some(v) =
                                        p.get("card.profile.device").and_then(|v| v.parse().ok())
                                    {
                                        sink.profile_device = Some(v);
                                    }
                                    if let Some(v) = p.get("api.bluez5.codec") {
                                        sink.codec = Some(v.to_uppercase());
                                    }
                                }
                                e1();
                            }
                        })
                        .param(move |_seq, kind, _index, _next, pod| {
                            if kind == ParamType::Latency {
                                let Some(Value::Object(o)) = pod.and_then(parse) else {
                                    return;
                                };
                                if let Some(ns) = latency_of(&o)
                                    && let Some(sink) = s2.borrow_mut().sinks.get_mut(&id)
                                {
                                    sink.latency_ns = Some(ns);
                                }
                                e2();
                                return;
                            }
                            if kind != ParamType::Props {
                                return;
                            }
                            let Some(Value::Object(o)) = pod.and_then(parse) else {
                                return;
                            };
                            if let Some(sink) = s2.borrow_mut().sinks.get_mut(&id) {
                                for p in &o.properties {
                                    match (p.key, &p.value) {
                                        (
                                            ss::SPA_PROP_channelVolumes,
                                            Value::ValueArray(ValueArray::Float(v)),
                                        ) => sink.volumes = v.clone(),
                                        (ss::SPA_PROP_mute, Value::Bool(m)) => sink.mute = *m,
                                        _ => {}
                                    }
                                }
                            }
                            e2();
                        })
                        .register();
                    let name = props.and_then(|p| p.get("node.name")).unwrap_or_default();
                    st.borrow_mut().sinks.insert(
                        id,
                        Sink {
                            name: name.to_owned(),
                            description: String::new(),
                            device: None,
                            profile_device: None,
                            codec: None,
                            volumes: Vec::new(),
                            mute: false,
                            latency_ns: None,
                            proxy: node,
                            _listener: Some(listener),
                        },
                    );
                }
                ObjectType::Device => {
                    if props.and_then(|p| p.get("media.class")) != Some("Audio/Device") {
                        return;
                    }
                    let Ok(device) = registry.bind::<Device, _>(obj) else {
                        return;
                    };
                    let id = obj.id;
                    let (s1, e1) = (st.clone(), em.clone());
                    let (s2, e2) = (st.clone(), em.clone());
                    let listener = device
                        .add_listener_local()
                        .info(move |info| {
                            if info.change_mask().contains(DeviceChangeMask::PARAMS)
                                && let Some(d) = s1.borrow_mut().devices.get_mut(&id)
                            {
                                d.asked += 1;
                                for t in readable(info.params(), DEVICE_PARAMS) {
                                    d.proxy.enum_params(d.asked, Some(t), 0, u32::MAX);
                                }
                            }
                            if !info.change_mask().contains(DeviceChangeMask::PROPS) {
                                return;
                            }
                            if let Some(p) = info.props()
                                && let Some(d) = s1.borrow_mut().devices.get_mut(&id)
                            {
                                if let Some(v) =
                                    p.get("device.description").or_else(|| p.get("device.nick"))
                                {
                                    d.description = v.to_owned();
                                }
                                if let Some(v) = p.get("device.name") {
                                    d.name = v.to_owned();
                                }
                                if let Some(v) = p.get("device.bus") {
                                    d.bus = v.to_owned();
                                }
                                if let Some(v) = p.get("device.form-factor") {
                                    d.form_factor = v.to_owned();
                                }
                            }
                            e1();
                        })
                        .param(move |seq, kind, _index, _next, pod| {
                            let Some(Value::Object(o)) = pod.and_then(parse) else {
                                return;
                            };
                            let route = route_of(&o);
                            let mut s = s2.borrow_mut();
                            let Some(d) = s.devices.get_mut(&id) else {
                                return;
                            };
                            match kind {
                                ParamType::EnumRoute => {
                                    if is_output(&o) {
                                        d.routes.retain(|r| r.index != route.index);
                                        d.routes.push(route);
                                        d.routes.sort_by_key(|r| r.index);
                                    }
                                }
                                ParamType::Route => {
                                    if d.answered != seq {
                                        d.answered = seq;
                                        d.active.clear();
                                        d.levels.clear();
                                    }
                                    if !is_output(&o) {
                                        return;
                                    }
                                    let level = route_level(&o);
                                    for dev in route_devices(&o) {
                                        d.active.insert(dev, route.index);
                                        if let Some(level) = &level {
                                            d.levels.insert(dev, level.clone());
                                        }
                                    }
                                }
                                ParamType::EnumProfile => {
                                    let profile = profile_of(&o);
                                    d.profiles.retain(|p| p.index != profile.index);
                                    d.profiles.push(profile);
                                }
                                _ => return,
                            }
                            drop(s);
                            e2();
                        })
                        .register();
                    st.borrow_mut().devices.insert(
                        id,
                        Dev {
                            name: String::new(),
                            description: String::new(),
                            bus: String::new(),
                            form_factor: String::new(),
                            routes: Vec::new(),
                            profiles: Vec::new(),
                            active: HashMap::new(),
                            asked: 0,
                            answered: 0,
                            levels: HashMap::new(),
                            proxy: device,
                            _listener: Some(listener),
                        },
                    );
                }
                ObjectType::Metadata => {
                    if props.and_then(|p| p.get("metadata.name")) != Some("default") {
                        return;
                    }
                    let Ok(meta) = registry.bind::<Metadata, _>(obj) else {
                        return;
                    };
                    let (s1, e1) = (st.clone(), em.clone());
                    let listener = meta
                        .add_listener_local()
                        .property(move |subject, key, _type, value| {
                            if subject == 0 && key == Some("default.audio.sink") {
                                s1.borrow_mut().default_sink = value.and_then(json_name);
                                e1();
                            }
                            0
                        })
                        .register();
                    st.borrow_mut().metadata = Some((obj.id, meta, listener));
                }
                _ => {}
            }
        })
        .global_remove({
            let st = state.clone();
            let em = emit.clone();
            move |id| {
                let removed = {
                    let mut s = st.borrow_mut();
                    let meta = s.metadata.as_ref().is_some_and(|(m, _, _)| *m == id);
                    if meta {
                        s.metadata = None;
                        s.default_sink = None;
                    }
                    s.sinks.remove(&id).is_some() || s.devices.remove(&id).is_some() || meta
                };
                if removed {
                    em();
                }
            }
        })
        .register();

    let st = state.clone();
    let attached = rx.attach(main_loop.loop_(), move |cmd| {
        command(&mut st.borrow_mut(), cmd)
    });
    main_loop.run();
    let rx = attached.deattach();
    drop(_registry_listener);
    drop(_core_listener);
    {
        let mut s = state.borrow_mut();
        s.sinks.clear();
        s.devices.clear();
        s.metadata = None;
    }
    Ok(rx)
}

const NODE_PARAMS: &[ParamType] = &[ParamType::Props, ParamType::Latency];
const DEVICE_PARAMS: &[ParamType] = &[
    ParamType::EnumProfile,
    ParamType::EnumRoute,
    ParamType::Route,
];

fn readable(params: &[ParamInfo], wanted: &[ParamType]) -> Vec<ParamType> {
    params
        .iter()
        .filter(|p| wanted.contains(&p.id()) && p.flags().contains(ParamInfoFlags::READ))
        .map(ParamInfo::id)
        .collect()
}

fn parse(pod: &Pod) -> Option<Value> {
    PodDeserializer::deserialize_any_from(pod.as_bytes())
        .ok()
        .map(|(_, v)| v)
}

fn json_name(value: &str) -> Option<String> {
    let at = value.find("\"name\"")?;
    let rest = &value[at + 6..];
    let start = rest.find('"')? + 1;
    let end = rest[start..].find('"')?;
    Some(rest[start..start + end].to_owned())
}

fn is_output(o: &Object) -> bool {
    o.properties.iter().any(|p| {
        p.key == ss::SPA_PARAM_ROUTE_direction
            && matches!(p.value, Value::Id(spa::utils::Id(d)) if d == ss::SPA_DIRECTION_OUTPUT)
    })
}

fn route_devices(o: &Object) -> Vec<i32> {
    o.properties
        .iter()
        .find_map(|p| match (p.key, &p.value) {
            (ss::SPA_PARAM_ROUTE_device, Value::Int(d)) => Some(vec![*d]),
            _ => None,
        })
        .unwrap_or_default()
}

fn route_of(o: &Object) -> Route {
    let mut r = Route {
        available: true,
        ..Route::default()
    };
    for p in &o.properties {
        match (p.key, &p.value) {
            (ss::SPA_PARAM_ROUTE_index, Value::Int(i)) => r.index = *i,
            (ss::SPA_PARAM_ROUTE_name, Value::String(s)) => r.name = s.clone(),
            (ss::SPA_PARAM_ROUTE_description, Value::String(s)) => r.description = s.clone(),
            (ss::SPA_PARAM_ROUTE_available, Value::Id(spa::utils::Id(a))) => {
                r.available = *a != ss::SPA_PARAM_AVAILABILITY_no
            }
            (ss::SPA_PARAM_ROUTE_devices, Value::ValueArray(ValueArray::Int(d))) => {
                r.devices = d.clone()
            }
            (ss::SPA_PARAM_ROUTE_profiles, Value::ValueArray(ValueArray::Int(p))) => {
                r.profiles = p.clone()
            }
            (ss::SPA_PARAM_ROUTE_info, Value::Struct(items)) => {
                let strings: Vec<&str> = items
                    .iter()
                    .filter_map(|v| match v {
                        Value::String(s) => Some(s.as_str()),
                        _ => None,
                    })
                    .collect();
                for pair in strings.chunks(2) {
                    match pair {
                        ["port.type", v] => r.port_type = v.to_string(),
                        ["device.product.name", v] => r.product = v.to_string(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    r
}

fn left_behind(active: &HashMap<i32, i32>, profile_device: i32) -> bool {
    !active.is_empty() && !active.contains_key(&profile_device)
}

fn profile_of(o: &Object) -> Profile {
    let mut profile = Profile {
        available: true,
        ..Profile::default()
    };
    for p in &o.properties {
        match (p.key, &p.value) {
            (ss::SPA_PARAM_PROFILE_index, Value::Int(i)) => profile.index = *i,
            (ss::SPA_PARAM_PROFILE_priority, Value::Int(i)) => profile.priority = *i,
            (ss::SPA_PARAM_PROFILE_available, Value::Id(spa::utils::Id(a))) => {
                profile.available = *a != ss::SPA_PARAM_AVAILABILITY_no
            }
            _ => {}
        }
    }
    profile
}

fn profile_for(profiles: &[Profile], route: &Route) -> Option<i32> {
    profiles
        .iter()
        .filter(|p| p.available && route.profiles.contains(&p.index))
        .max_by_key(|p| p.priority)
        .map(|p| p.index)
}

fn kind_of(text: &str) -> Kind {
    let t = text.to_ascii_lowercase();
    if t.contains("hdmi") || t.contains("displayport") || t.contains("iec958") {
        Kind::Hdmi
    } else if t.contains("headset") || t.contains("handsfree") || t.contains("hands-free") {
        Kind::Headset
    } else if t.contains("headphone") {
        Kind::Headphones
    } else if t.contains("speaker") {
        Kind::Speakers
    } else {
        Kind::Other
    }
}

fn volume_of(volumes: &[f32]) -> f32 {
    to_cubic(volumes.iter().copied().fold(0.0, f32::max))
}

fn route_level(o: &Object) -> Option<(Vec<f32>, bool)> {
    let props = o.properties.iter().find_map(|p| match (p.key, &p.value) {
        (ss::SPA_PARAM_ROUTE_props, Value::Object(props)) => Some(props),
        _ => None,
    })?;
    let mut volumes = None;
    let mut mute = false;
    for p in &props.properties {
        match (p.key, &p.value) {
            (ss::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(v))) => {
                volumes = Some(v.clone())
            }
            (ss::SPA_PROP_mute, Value::Bool(m)) => mute = *m,
            _ => {}
        }
    }
    volumes.filter(|v| !v.is_empty()).map(|v| (v, mute))
}

fn outputs(s: &State) -> Vec<Output> {
    let mut list = Vec::new();
    let mut sinks: Vec<&Sink> = s.sinks.values().collect();
    sinks.sort_by(|a, b| a.name.cmp(&b.name));
    for sink in sinks {
        if sink.name.is_empty() || sink.volumes.is_empty() {
            continue;
        }
        let is_default = s.default_sink.as_deref() == Some(sink.name.as_str());
        let dev = sink.device.and_then(|d| s.devices.get(&d));
        let volume = volume_of(&sink.volumes);
        if let Some(dev) = dev
            && dev.bus == "bluetooth"
        {
            let kind = match dev.form_factor.as_str() {
                "headset" | "hands-free" => Kind::Headset,
                "headphone" => Kind::Headphones,
                "speaker" => Kind::Speaker,
                _ => Kind::Headphones,
            };
            let sub = "Bluetooth".to_owned();
            list.push((
                (sink.name.clone(), 0),
                Output {
                    id: sink.name.clone(),
                    title: if dev.description.is_empty() {
                        sink.description.clone()
                    } else {
                        dev.description.clone()
                    },
                    sub,
                    kind,
                    bluetooth: true,
                    codec: sink.codec.clone(),
                    available: true,
                    standby: false,
                    selected: is_default,
                    volume,
                    mute: sink.mute,
                    latency_ms: sink.latency_ns.map(latency_ms),
                },
            ));
            continue;
        }
        if let (Some(dev), Some(pd)) = (dev, sink.profile_device)
            && left_behind(&dev.active, pd)
        {
            continue;
        }
        let routes: Vec<&Route> = match (dev, sink.profile_device) {
            (Some(dev), Some(pd)) => dev
                .routes
                .iter()
                .filter(|r| r.devices.contains(&pd))
                .collect(),
            _ => Vec::new(),
        };
        if routes.is_empty() {
            list.push((
                (sink.name.clone(), 0),
                Output {
                    id: sink.name.clone(),
                    title: sink.description.clone(),
                    sub: dev.map(|d| d.description.clone()).unwrap_or_default(),
                    kind: kind_of(&format!("{} {}", sink.name, sink.description)),
                    bluetooth: false,
                    codec: None,
                    available: true,
                    standby: false,
                    selected: is_default,
                    volume,
                    mute: sink.mute,
                    latency_ms: None,
                },
            ));
            continue;
        }
        let dev = dev.expect("routes imply a device");
        let active = sink
            .profile_device
            .and_then(|pd| dev.active.get(&pd).copied());
        let (volume, mute) = sink
            .profile_device
            .and_then(|pd| dev.levels.get(&pd))
            .map_or((volume, sink.mute), |(v, m)| (volume_of(v), *m));
        for r in routes {
            let on = active == Some(r.index);
            let output = Output {
                selected: is_default && on,
                volume: if on { volume } else { 0.0 },
                mute: on && mute,
                ..route_output(dev, r, sink)
            };
            list.push((place(dev, &sink.name, r), output));
        }
    }
    let mut devices: Vec<(&u32, &Dev)> = s.devices.iter().collect();
    devices.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    for (id, dev) in devices {
        if dev.bus == "bluetooth" {
            continue;
        }
        for r in &dev.routes {
            let live = s.sinks.values().any(|k| {
                k.device == Some(*id)
                    && !k.name.is_empty()
                    && !k.volumes.is_empty()
                    && k.profile_device
                        .is_some_and(|pd| r.devices.contains(&pd) && !left_behind(&dev.active, pd))
            });
            if !live && r.available && profile_for(&dev.profiles, r).is_some() {
                list.push((place(dev, "", r), standby_output(dev, r)));
            }
        }
    }
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list.into_iter().map(|(_, output)| output).collect()
}

fn place(dev: &Dev, sink: &str, r: &Route) -> (String, i32) {
    let owner = if dev.name.is_empty() { sink } else { &dev.name };
    (owner.to_owned(), r.index)
}

fn route_id(dev: &Dev, sink: &str, route: &str) -> String {
    let owner = if dev.name.is_empty() { sink } else { &dev.name };
    format!("{owner}|{route}")
}

fn route_output(dev: &Dev, r: &Route, sink: &Sink) -> Output {
    Output {
        id: route_id(dev, &sink.name, &r.name),
        standby: false,
        ..standby_output(dev, r)
    }
}

fn standby_output(dev: &Dev, r: &Route) -> Output {
    let kind = kind_of(&format!("{} {} {}", r.port_type, r.name, r.description));
    let named = kind == Kind::Hdmi && !r.product.is_empty();
    let sub = if !r.available {
        "Unplugged".to_owned()
    } else if named {
        r.description.clone()
    } else {
        dev.description.clone()
    };
    Output {
        id: route_id(dev, "", &r.name),
        title: if named {
            r.product.clone()
        } else {
            r.description.clone()
        },
        sub,
        kind,
        bluetooth: false,
        codec: None,
        available: r.available,
        standby: true,
        selected: false,
        volume: 0.0,
        mute: false,
        latency_ms: None,
    }
}

fn latency_of(o: &Object) -> Option<i64> {
    let mut input = false;
    let mut ns = None;
    for p in &o.properties {
        match (p.key, &p.value) {
            (ss::SPA_PARAM_LATENCY_direction, Value::Id(d)) => {
                input = d.0 == ss::SPA_DIRECTION_INPUT;
            }
            (ss::SPA_PARAM_LATENCY_maxNs, Value::Long(v)) => ns = Some(*v),
            _ => {}
        }
    }
    if input { ns } else { None }
}

fn latency_ms(ns: i64) -> u32 {
    let ms = (ns.max(0) as f64 / 1_000_000.0 / 10.0).round() * 10.0;
    ms as u32
}

fn pod_bytes(value: &Value) -> Option<Vec<u8>> {
    PodSerializer::serialize(Cursor::new(Vec::new()), value)
        .ok()
        .map(|(c, _)| c.into_inner())
}

fn route_param(index: i32, device: i32, props: Option<Value>) -> Value {
    let mut properties = vec![
        Property::new(ss::SPA_PARAM_ROUTE_index, Value::Int(index)),
        Property::new(ss::SPA_PARAM_ROUTE_device, Value::Int(device)),
    ];
    if let Some(p) = props {
        properties.push(Property::new(ss::SPA_PARAM_ROUTE_props, p));
    }
    properties.push(Property::new(ss::SPA_PARAM_ROUTE_save, Value::Bool(true)));
    Value::Object(Object {
        type_: ss::SPA_TYPE_OBJECT_ParamRoute,
        id: ss::SPA_PARAM_Route,
        properties,
    })
}

fn props_value(channels: usize, volume: f32, mute: bool) -> Value {
    let linear = to_linear(volume);
    Value::Object(Object {
        type_: ss::SPA_TYPE_OBJECT_Props,
        id: ss::SPA_PARAM_Props,
        properties: vec![
            Property::new(
                ss::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(vec![linear; channels.max(1)])),
            ),
            Property::new(ss::SPA_PROP_mute, Value::Bool(mute)),
        ],
    })
}

fn set_device_route(dev: &Dev, value: &Value) {
    if let Some(bytes) = pod_bytes(value)
        && let Some(pod) = Pod::from_bytes(&bytes)
    {
        dev.proxy.set_param(ParamType::Route, 0, pod);
    }
}

fn split_id(id: &str) -> (&str, Option<&str>) {
    match id.split_once('|') {
        Some((n, r)) => (n, Some(r)),
        None => (id, None),
    }
}

fn command(s: &mut State, cmd: Cmd) {
    match cmd {
        Cmd::Select(id) => {
            s.pending = None;
            if !select(s, &id) && switch_profile(s, &id) {
                s.pending = Some((id, Instant::now()));
            }
        }
        Cmd::Volume(id, volume, mute) => {
            let Some(target) = id.or_else(|| s.default_sink.clone()) else {
                return;
            };
            let (owner, route) = split_id(&target);
            let Some(sink) = find_sink(s, owner, route) else {
                return;
            };
            let props = props_value(sink.volumes.len(), volume, mute);
            if let (Some(dev), Some(pd)) = (
                sink.device.and_then(|d| s.devices.get(&d)),
                sink.profile_device,
            ) && let Some(index) = route_index(&dev.routes, &dev.active, pd, route)
            {
                set_device_route(dev, &route_param(index, pd, Some(props)));
                return;
            }
            if let Some(bytes) = pod_bytes(&props)
                && let Some(pod) = Pod::from_bytes(&bytes)
            {
                sink.proxy.set_param(ParamType::Props, 0, pod);
            }
        }
    }
}

fn find_device<'a>(s: &'a State, owner: &str) -> Option<(u32, &'a Dev)> {
    s.devices
        .iter()
        .find(|(_, d)| d.name == owner)
        .map(|(id, d)| (*id, d))
}

fn find_sink<'a>(s: &'a State, owner: &str, route: Option<&str>) -> Option<&'a Sink> {
    let Some((id, dev)) = find_device(s, owner) else {
        return s.sinks.values().find(|k| k.name == owner);
    };
    let route = dev.routes.iter().find(|r| Some(r.name.as_str()) == route)?;
    s.sinks.values().find(|k| {
        k.device == Some(id)
            && !k.name.is_empty()
            && k.profile_device
                .is_some_and(|pd| route.devices.contains(&pd) && !left_behind(&dev.active, pd))
    })
}

fn select(s: &State, id: &str) -> bool {
    let (owner, route) = split_id(id);
    let Some(sink) = find_sink(s, owner, route) else {
        return false;
    };
    if let (Some(route), Some(dev), Some(pd)) = (
        route,
        sink.device.and_then(|d| s.devices.get(&d)),
        sink.profile_device,
    ) && let Some(r) = dev.routes.iter().find(|r| r.name == route)
        && dev.active.get(&pd) != Some(&r.index)
    {
        set_device_route(dev, &route_param(r.index, pd, None));
    }
    let Some((_, meta, _)) = &s.metadata else {
        return false;
    };
    let value = format!("{{\"name\":\"{}\"}}", sink.name.replace('"', ""));
    meta.set_property(
        0,
        "default.configured.audio.sink",
        Some("Spa:String:JSON"),
        Some(&value),
    );
    true
}

fn switch_profile(s: &State, id: &str) -> bool {
    let (owner, route) = split_id(id);
    let Some((_, dev)) = find_device(s, owner) else {
        return false;
    };
    let Some(index) = dev
        .routes
        .iter()
        .find(|r| Some(r.name.as_str()) == route)
        .and_then(|r| profile_for(&dev.profiles, r))
    else {
        return false;
    };
    let value = Value::Object(Object {
        type_: ss::SPA_TYPE_OBJECT_ParamProfile,
        id: ss::SPA_PARAM_Profile,
        properties: vec![
            Property::new(ss::SPA_PARAM_PROFILE_index, Value::Int(index)),
            Property::new(ss::SPA_PARAM_PROFILE_save, Value::Bool(true)),
        ],
    });
    if let Some(bytes) = pod_bytes(&value)
        && let Some(pod) = Pod::from_bytes(&bytes)
    {
        dev.proxy.set_param(ParamType::Profile, 0, pod);
    }
    true
}

fn finish_pending(s: &mut State) {
    if let Some((id, since)) = s.pending.clone()
        && (since.elapsed() > PENDING_FOR || !offered(s, &id) || select(s, &id))
    {
        s.pending = None;
    }
}

fn offered(s: &State, id: &str) -> bool {
    let (owner, route) = split_id(id);
    find_device(s, owner).is_some_and(|(_, dev)| {
        dev.routes
            .iter()
            .any(|r| Some(r.name.as_str()) == route && r.available)
    })
}

fn route_index(
    routes: &[Route],
    active: &HashMap<i32, i32>,
    profile_device: i32,
    route: Option<&str>,
) -> Option<i32> {
    match route {
        Some(name) => routes
            .iter()
            .find(|r| r.name == name && r.devices.contains(&profile_device))
            .map(|r| r.index),
        None => active.get(&profile_device).copied(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_latency_to_ten_milliseconds() {
        assert_eq!(latency_ms(183_400_000), 180);
        assert_eq!(latency_ms(186_000_000), 190);
        assert_eq!(latency_ms(-5), 0);
    }

    #[test]
    fn reads_the_default_sink_name() {
        assert_eq!(
            json_name(r#"{ "name": "alsa_output.pci-0000_00_1f.3.analog-stereo" }"#).as_deref(),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo")
        );
        assert_eq!(json_name("{}"), None);
    }

    #[test]
    fn volume_goes_to_the_named_route_not_the_active_one() {
        let route = |index, name: &str| Route {
            index,
            name: name.into(),
            devices: vec![3],
            ..Route::default()
        };
        let routes = [
            route(0, "analog-output-speaker"),
            route(1, "analog-output-headphones"),
        ];
        let active = HashMap::from([(3, 0)]);
        assert_eq!(
            route_index(&routes, &active, 3, Some("analog-output-headphones")),
            Some(1)
        );
        assert_eq!(route_index(&routes, &active, 3, None), Some(0));
        assert_eq!(
            route_index(&routes, &active, 4, Some("analog-output-speaker")),
            None
        );
        assert_eq!(
            split_id("alsa_output.pci|analog-output-speaker"),
            ("alsa_output.pci", Some("analog-output-speaker"))
        );
        assert_eq!(split_id("bluez_output.AA"), ("bluez_output.AA", None));
    }

    #[test]
    fn reads_volume_and_mute_from_the_route_props() {
        let route = |props: Vec<Property>| Object {
            type_: ss::SPA_TYPE_OBJECT_ParamRoute,
            id: ss::SPA_PARAM_Route,
            properties: vec![
                Property::new(ss::SPA_PARAM_ROUTE_index, Value::Int(1)),
                Property::new(
                    ss::SPA_PARAM_ROUTE_props,
                    Value::Object(Object {
                        type_: ss::SPA_TYPE_OBJECT_Props,
                        id: ss::SPA_PARAM_Route,
                        properties: props,
                    }),
                ),
            ],
        };
        let set = props_value(2, 0.3, true);
        let Value::Object(set) = set else {
            unreachable!()
        };
        let (volumes, mute) = route_level(&route(set.properties)).unwrap();
        assert!(mute);
        assert!((volume_of(&volumes) - 0.3).abs() < 1e-4);
        assert_eq!(
            route_level(&route(vec![Property::new(
                ss::SPA_PROP_mute,
                Value::Bool(true)
            )])),
            None
        );
    }

    #[test]
    fn picks_the_richest_available_profile_that_has_the_route() {
        let profile = |index, priority, available| Profile {
            index,
            priority,
            available,
        };
        let profiles = [
            profile(1, 6565, true),
            profile(3, 5965, true),
            profile(4, 5900, true),
            profile(9, 9000, false),
        ];
        let hdmi = Route {
            profiles: vec![4, 3, 9],
            ..Route::default()
        };
        assert_eq!(profile_for(&profiles, &hdmi), Some(3));
        assert_eq!(profile_for(&profiles, &Route::default()), None);
    }

    #[test]
    fn a_sink_without_an_active_route_is_left_behind() {
        let active = HashMap::from([(7, 4)]);
        assert!(!left_behind(&active, 7));
        assert!(left_behind(&active, 6));
        assert!(!left_behind(&HashMap::new(), 6));
    }

    #[test]
    fn names_route_kinds() {
        assert_eq!(
            kind_of("headphones analog-output-headphones Headphones"),
            Kind::Headphones
        );
        assert_eq!(kind_of("hdmi hdmi-output-0 HDMI / DisplayPort"), Kind::Hdmi);
        assert_eq!(
            kind_of("speaker analog-output-speaker Speakers"),
            Kind::Speakers
        );
    }
}
