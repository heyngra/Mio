#[cfg(target_os = "linux")]
pub use linux::Gamma;

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub struct Gamma;

#[cfg(not(target_os = "linux"))]
impl Gamma {
    pub fn set(&mut self, _point: Option<mio_ui_state::nightlight::Whitepoint>) {}
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::File;
    use std::io::{self, ErrorKind, Read, Seek, Write};
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

    use mio_ui_state::nightlight::{Whitepoint, ramp};
    use wayland_client::backend::WaylandError;
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_output::WlOutput;
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
    use wayland_protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1;
    use wayland_protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_v1::{
        self, ZwlrGammaControlV1,
    };

    struct Link {
        tx: Sender<Option<Whitepoint>>,
        wake: UnixStream,
    }

    #[derive(Default)]
    enum Thread {
        #[default]
        Idle,
        Running(Link),
        Gone,
    }

    #[derive(Default)]
    pub struct Gamma {
        thread: Thread,
    }

    impl Gamma {
        pub fn set(&mut self, point: Option<Whitepoint>) {
            if matches!(self.thread, Thread::Idle) && point.is_some() {
                self.thread = spawn().map_or(Thread::Gone, Thread::Running);
            }
            let Thread::Running(link) = &self.thread else {
                return;
            };
            if link.tx.send(point).is_err() {
                self.thread = Thread::Gone;
                return;
            }
            let _ = (&link.wake).write(&[1]);
        }
    }

    fn spawn() -> Option<Link> {
        let (tx, rx) = mpsc::channel();
        let (wake, woken) = UnixStream::pair()
            .and_then(|(a, b)| {
                a.set_nonblocking(true)?;
                b.set_nonblocking(true)?;
                Ok((a, b))
            })
            .map_err(|e| eprintln!("mio: night light: {e}"))
            .ok()?;
        std::thread::Builder::new()
            .name("mio-gamma".into())
            .spawn(move || {
                if let Err(e) = run(rx, woken) {
                    eprintln!("mio: night light: {e}");
                }
            })
            .map_err(|e| eprintln!("mio: cannot start the night light: {e}"))
            .ok()?;
        Some(Link { tx, wake })
    }

    struct Head {
        name: u32,
        output: WlOutput,
        control: Option<ZwlrGammaControlV1>,
        size: usize,
        refused: bool,
    }

    struct Heads {
        manager: ZwlrGammaControlManagerV1,
        heads: Vec<Head>,
        point: Option<Whitepoint>,
    }

    impl Heads {
        fn add(&mut self, registry: &WlRegistry, name: u32, qh: &QueueHandle<Self>) {
            self.heads.push(Head {
                name,
                output: registry.bind(name, 1, qh, ()),
                control: None,
                size: 0,
                refused: false,
            });
            self.sync_head(self.heads.len() - 1, qh);
        }

        fn sync(&mut self, qh: &QueueHandle<Self>) {
            for at in 0..self.heads.len() {
                self.sync_head(at, qh);
            }
        }

        fn sync_head(&mut self, at: usize, qh: &QueueHandle<Self>) {
            let head = &mut self.heads[at];
            let Some(point) = self.point else {
                if let Some(control) = head.control.take() {
                    control.destroy();
                }
                head.size = 0;
                return;
            };
            match &head.control {
                None if !head.refused => {
                    head.control =
                        Some(self.manager.get_gamma_control(&head.output, qh, head.name));
                }
                Some(control) if head.size > 0 => {
                    if let Err(e) = send_ramp(control, point, head.size) {
                        eprintln!("mio: night light: cannot hand over the ramp: {e}");
                    }
                }
                _ => {}
            }
        }
    }

    fn send_ramp(control: &ZwlrGammaControlV1, point: Whitepoint, size: usize) -> io::Result<()> {
        let bytes: Vec<u8> = ramp(point, size)
            .into_iter()
            .flat_map(u16::to_ne_bytes)
            .collect();
        let fd = unsafe { libc::memfd_create(c"mio-gamma".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        file.write_all(&bytes)?;
        file.rewind()?;
        control.set_gamma(file.as_fd());
        Ok(())
    }

    impl Dispatch<WlRegistry, GlobalListContents> for Heads {
        fn event(
            state: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            match event {
                wl_registry::Event::Global {
                    name, interface, ..
                } if interface == "wl_output" => state.add(registry, name, qh),
                wl_registry::Event::GlobalRemove { name } => {
                    if let Some(at) = state.heads.iter().position(|h| h.name == name)
                        && let Some(control) = state.heads.remove(at).control
                    {
                        control.destroy();
                    }
                }
                _ => {}
            }
        }
    }

    impl Dispatch<ZwlrGammaControlV1, u32> for Heads {
        fn event(
            state: &mut Self,
            _: &ZwlrGammaControlV1,
            event: zwlr_gamma_control_v1::Event,
            name: &u32,
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            let Some(at) = state.heads.iter().position(|h| h.name == *name) else {
                return;
            };
            match event {
                zwlr_gamma_control_v1::Event::GammaSize { size } => {
                    state.heads[at].size = size as usize;
                    state.sync_head(at, qh);
                }
                zwlr_gamma_control_v1::Event::Failed => {
                    let head = &mut state.heads[at];
                    if let Some(control) = head.control.take() {
                        control.destroy();
                    }
                    head.size = 0;
                    head.refused = true;
                    eprintln!("mio: night light: the compositor refused a gamma ramp");
                }
                _ => {}
            }
        }
    }

    delegate_noop!(Heads: ignore WlOutput);
    delegate_noop!(Heads: ZwlrGammaControlManagerV1);

    fn run(rx: Receiver<Option<Whitepoint>>, woken: UnixStream) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<Heads>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let manager = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| "the compositor offers no gamma control".to_string())?;
        let mut heads = Heads {
            manager,
            heads: Vec::new(),
            point: None,
        };
        let outputs: Vec<u32> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|g| g.interface == "wl_output")
                .map(|g| g.name)
                .collect()
        });
        for name in outputs {
            heads.add(globals.registry(), name, &qh);
        }
        loop {
            queue
                .dispatch_pending(&mut heads)
                .map_err(|e| e.to_string())?;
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
                        Ok(point) => heads.point = point,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return Ok(()),
                    }
                }
                heads.sync(&qh);
            }
        }
    }
}
