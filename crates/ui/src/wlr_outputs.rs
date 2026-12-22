#[cfg(target_os = "linux")]
pub use linux::Client;

#[cfg(not(target_os = "linux"))]
use mio_ui_state::screens::Placement;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum Report {
    Heads(Vec<mio_ui_state::screens::Head>),
    Failed,
}

#[cfg(not(target_os = "linux"))]
pub struct Client;

#[cfg(not(target_os = "linux"))]
impl Client {
    pub fn start(_report: impl Fn(Report) + Send + 'static) -> Option<Self> {
        None
    }

    pub fn apply(&self, _plan: Vec<Placement>) {}
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

    use mio_ui_state::screens::{Head, Mode, Placement, order};
    use wayland_client::backend::{ObjectId, WaylandError};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
    use wayland_protocols_wlr::output_management::v1::client::zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1;
    use wayland_protocols_wlr::output_management::v1::client::zwlr_output_configuration_v1::{
        self, ZwlrOutputConfigurationV1,
    };
    use wayland_protocols_wlr::output_management::v1::client::zwlr_output_head_v1::{
        self, AdaptiveSyncState, ZwlrOutputHeadV1,
    };
    use wayland_protocols_wlr::output_management::v1::client::zwlr_output_manager_v1::{
        self, ZwlrOutputManagerV1,
    };
    use wayland_protocols_wlr::output_management::v1::client::zwlr_output_mode_v1::{
        self, ZwlrOutputModeV1,
    };

    use super::Report;

    pub struct Client {
        tx: Sender<Vec<Placement>>,
        wake: UnixStream,
    }

    impl Client {
        pub fn start(report: impl Fn(Report) + Send + 'static) -> Option<Self> {
            std::env::var_os("WAYLAND_DISPLAY")?;
            let (tx, rx) = mpsc::channel();
            let (wake, woken) = UnixStream::pair()
                .and_then(|(a, b)| {
                    a.set_nonblocking(true)?;
                    b.set_nonblocking(true)?;
                    Ok((a, b))
                })
                .map_err(|e| eprintln!("mio: screens: {e}"))
                .ok()?;
            std::thread::Builder::new()
                .name("mio-screens".into())
                .spawn(move || {
                    if let Err(e) = run(rx, woken, report) {
                        eprintln!("mio: screens: {e}");
                    }
                })
                .map_err(|e| eprintln!("mio: cannot start the screen watcher: {e}"))
                .ok()?;
            Some(Self { tx, wake })
        }

        pub fn apply(&self, plan: Vec<Placement>) {
            if self.tx.send(plan).is_ok() {
                let _ = (&self.wake).write(&[1]);
            }
        }
    }

    struct ModeEntry {
        proxy: ZwlrOutputModeV1,
        mode: Mode,
    }

    struct HeadEntry {
        proxy: ZwlrOutputHeadV1,
        head: Head,
        modes: Vec<ModeEntry>,
        current: Option<ObjectId>,
        adaptive: bool,
    }

    #[derive(Default)]
    struct State {
        heads: Vec<HeadEntry>,
        serial: Option<u32>,
        reported: Vec<Head>,
        fresh: bool,
        pending: Option<Vec<Placement>>,
        busy: bool,
        failed: bool,
    }

    impl State {
        fn head_mut(&mut self, id: &ObjectId) -> Option<&mut HeadEntry> {
            self.heads.iter_mut().find(|h| h.proxy.id() == *id)
        }

        fn snapshot(&self) -> Vec<Head> {
            let mut heads: Vec<Head> = self
                .heads
                .iter()
                .map(|entry| {
                    let mut head = entry.head.clone();
                    head.modes = entry.modes.iter().map(|m| m.mode).collect();
                    head.current = entry
                        .current
                        .as_ref()
                        .and_then(|id| entry.modes.iter().position(|m| m.proxy.id() == *id));
                    head
                })
                .collect();
            order(&mut heads);
            heads
        }

        fn send(&mut self, manager: &ZwlrOutputManagerV1, qh: &QueueHandle<Self>) {
            if self.busy {
                return;
            }
            let (Some(serial), Some(plan)) = (self.serial, self.pending.as_ref()) else {
                return;
            };
            let config = manager.create_configuration(serial, qh, ());
            for entry in &self.heads {
                let placed = plan.iter().find(|p| p.connector == entry.head.connector);
                let enabled = placed.map_or(entry.head.enabled, |p| p.enabled);
                if !enabled {
                    config.disable_head(&entry.proxy);
                    continue;
                }
                let head = config.enable_head(&entry.proxy, qh, ());
                let Some(p) = placed else { continue };
                if let Some(mode) = entry.modes.get(p.mode) {
                    head.set_mode(&mode.proxy);
                }
                head.set_position(p.x, p.y);
                head.set_scale(p.scale);
                if entry.adaptive && head.version() >= 4 {
                    head.set_adaptive_sync(AdaptiveSyncState::Enabled);
                }
            }
            config.apply();
            self.busy = true;
        }
    }

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwlrOutputManagerV1, ()> for State {
        fn event(
            state: &mut Self,
            _: &ZwlrOutputManagerV1,
            event: zwlr_output_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                zwlr_output_manager_v1::Event::Head { head } => state.heads.push(HeadEntry {
                    proxy: head,
                    head: Head {
                        scale: 1.0,
                        ..Head::default()
                    },
                    modes: Vec::new(),
                    current: None,
                    adaptive: false,
                }),
                zwlr_output_manager_v1::Event::Done { serial } => {
                    state.serial = Some(serial);
                    state.fresh = true;
                }
                _ => {}
            }
        }

        event_created_child!(State, ZwlrOutputManagerV1, [
            zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
        ]);
    }

    impl Dispatch<ZwlrOutputHeadV1, ()> for State {
        fn event(
            state: &mut Self,
            proxy: &ZwlrOutputHeadV1,
            event: zwlr_output_head_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use zwlr_output_head_v1::Event as E;
            let id = proxy.id();
            if matches!(event, E::Finished) {
                state.heads.retain(|h| h.proxy.id() != id);
                if proxy.version() >= 3 {
                    proxy.release();
                }
                return;
            }
            let Some(entry) = state.head_mut(&id) else {
                return;
            };
            match event {
                E::Name { name } => entry.head.connector = name,
                E::Transform {
                    transform: WEnum::Value(transform),
                } => {
                    use wayland_client::protocol::wl_output::Transform as T;
                    entry.head.turned =
                        matches!(transform, T::_90 | T::_270 | T::Flipped90 | T::Flipped270);
                }
                E::Make { make } => entry.head.make = make,
                E::Model { model } => entry.head.model = model,
                E::SerialNumber { serial_number } => entry.head.serial = serial_number,
                E::PhysicalSize { width, height } => {
                    entry.head.width_mm = width;
                    entry.head.height_mm = height;
                }
                E::Mode { mode } => entry.modes.push(ModeEntry {
                    proxy: mode,
                    mode: Mode {
                        width: 0,
                        height: 0,
                        mhz: 0,
                        preferred: false,
                    },
                }),
                E::Enabled { enabled } => {
                    entry.head.enabled = enabled != 0;
                    if enabled == 0 {
                        entry.current = None;
                    }
                }
                E::CurrentMode { mode } => entry.current = Some(mode.id()),
                E::Position { x, y } => (entry.head.x, entry.head.y) = (x, y),
                E::Scale { scale } => entry.head.scale = scale,
                E::AdaptiveSync {
                    state: WEnum::Value(on),
                } if entry.head.enabled => {
                    entry.adaptive = on == AdaptiveSyncState::Enabled;
                }
                _ => {}
            }
        }

        event_created_child!(State, ZwlrOutputHeadV1, [
            zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
        ]);
    }

    impl Dispatch<ZwlrOutputModeV1, ()> for State {
        fn event(
            state: &mut Self,
            proxy: &ZwlrOutputModeV1,
            event: zwlr_output_mode_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use zwlr_output_mode_v1::Event as E;
            let id = proxy.id();
            for entry in &mut state.heads {
                let Some(at) = entry.modes.iter().position(|m| m.proxy.id() == id) else {
                    continue;
                };
                let mode = &mut entry.modes[at].mode;
                match event {
                    E::Size { width, height } => (mode.width, mode.height) = (width, height),
                    E::Refresh { refresh } => mode.mhz = refresh,
                    E::Preferred => mode.preferred = true,
                    E::Finished => {
                        entry.modes.remove(at);
                        if proxy.version() >= 3 {
                            proxy.release();
                        }
                    }
                    _ => {}
                }
                return;
            }
        }
    }

    impl Dispatch<ZwlrOutputConfigurationV1, ()> for State {
        fn event(
            state: &mut Self,
            proxy: &ZwlrOutputConfigurationV1,
            event: zwlr_output_configuration_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use zwlr_output_configuration_v1::Event as E;
            match event {
                E::Succeeded => state.pending = None,
                E::Failed => {
                    state.pending = None;
                    state.failed = true;
                }
                E::Cancelled => state.serial = None,
                _ => return,
            }
            state.busy = false;
            proxy.destroy();
        }
    }

    impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for State {
        fn event(
            _: &mut Self,
            _: &ZwlrOutputConfigurationHeadV1,
            _: <ZwlrOutputConfigurationHeadV1 as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    fn run(
        rx: Receiver<Vec<Placement>>,
        woken: UnixStream,
        report: impl Fn(Report),
    ) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let manager: ZwlrOutputManagerV1 = globals
            .bind(&qh, 1..=4, ())
            .map_err(|_| "the compositor offers no output management".to_string())?;
        let mut state = State::default();
        loop {
            queue
                .dispatch_pending(&mut state)
                .map_err(|e| e.to_string())?;
            if std::mem::take(&mut state.fresh) {
                let heads = state.snapshot();
                if heads != state.reported {
                    let connectors =
                        |h: &[Head]| h.iter().map(|h| h.connector.clone()).collect::<Vec<_>>();
                    if connectors(&heads) != connectors(&state.reported) {
                        state.pending = None;
                    }
                    state.reported = heads.clone();
                    report(Report::Heads(heads));
                }
            }
            if std::mem::take(&mut state.failed) {
                report(Report::Failed);
            }
            state.send(&manager, &qh);
            queue.flush().map_err(|e| e.to_string())?;
            let Some(guard) = queue.prepare_read() else {
                continue;
            };
            let mut fds =
                [guard.connection_fd().as_raw_fd(), woken.as_raw_fd()].map(|fd| libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(e.to_string());
            }
            if fds[0].revents == 0 {
                drop(guard);
            } else {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            if fds[1].revents != 0 {
                let mut buf = [0u8; 64];
                while (&woken).read(&mut buf).is_ok_and(|n| n > 0) {}
                loop {
                    match rx.try_recv() {
                        Ok(plan) => state.pending = Some(plan),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return Ok(()),
                    }
                }
            }
        }
    }
}
