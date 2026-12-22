#[cfg(any(target_os = "linux", test))]
fn refresh_hz(current_mhz: i32) -> Option<f64> {
    (current_mhz > 0).then_some(f64::from(current_mhz) / 1000.0)
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panel {
    pub width_px: i32,
    pub height_px: i32,
    pub width_mm: i32,
    pub height_mm: i32,
}

#[cfg(target_os = "linux")]
pub fn watch_wayland(on_outputs: impl Fn(Vec<OutputMode>) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("mio-outputs".into())
        .spawn(move || {
            if let Err(e) = linux::run(on_outputs) {
                eprintln!("mio: cannot read the display refresh rate: {e}");
            }
        });
    if let Err(e) = spawned {
        eprintln!("mio: cannot start the output watcher: {e}");
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct OutputMode {
    pub id: u32,
    pub panel: Panel,
    mhz: i32,
}

#[cfg(target_os = "linux")]
static MAIN_OUTPUT: std::sync::Mutex<Option<OutputMode>> = std::sync::Mutex::new(None);

#[cfg(target_os = "linux")]
pub fn set_main_output(mode: Option<OutputMode>) {
    *MAIN_OUTPUT.lock().unwrap_or_else(|e| e.into_inner()) = mode;
}

#[cfg(target_os = "linux")]
pub fn main_output() -> Option<OutputMode> {
    *MAIN_OUTPUT.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(target_os = "linux")]
impl OutputMode {
    pub fn of_head(head: &mio_ui_state::screens::Head) -> Option<Self> {
        let mode = head.modes.get(head.current?)?;
        Some(Self {
            id: 0,
            panel: Panel {
                width_px: mode.width,
                height_px: mode.height,
                width_mm: head.width_mm,
                height_mm: head.height_mm,
            },
            mhz: mode.mhz,
        })
    }

    pub fn paced_at(self, other: Option<Self>) -> Self {
        Self {
            mhz: other.map_or(self.mhz, |o| o.mhz),
            ..self
        }
    }
}

#[cfg(any(target_os = "linux", test))]
impl OutputMode {
    pub fn hz(self) -> Option<f64> {
        refresh_hz(self.mhz)
    }
}

#[cfg(any(target_os = "linux", test))]
pub fn choose_output(modes: &[OutputMode], preferred: Option<u32>) -> Option<OutputMode> {
    modes.iter().copied().max_by_key(|mode| {
        (
            preferred == Some(mode.id),
            i64::from(mode.panel.width_px) * i64::from(mode.panel.height_px),
            mode.mhz,
            std::cmp::Reverse(mode.id),
        )
    })
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;

    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_output, wl_registry};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

    use super::{OutputMode, Panel};

    const OUTPUT_VERSION: u32 = 3;

    struct Output {
        proxy: wl_output::WlOutput,
        pending_panel: Panel,
        pending_mhz: i32,
        current: Option<(Panel, i32)>,
    }

    struct Outputs<F: Fn(Vec<OutputMode>)> {
        outputs: HashMap<u32, Output>,
        reported: Vec<OutputMode>,
        on_outputs: F,
    }

    impl<F: Fn(Vec<OutputMode>) + 'static> Outputs<F> {
        fn bind(
            &mut self,
            registry: &wl_registry::WlRegistry,
            name: u32,
            version: u32,
            qh: &QueueHandle<Self>,
        ) {
            self.outputs.entry(name).or_insert_with(|| Output {
                proxy: registry.bind(name, version.min(OUTPUT_VERSION), qh, name),
                pending_panel: Panel {
                    width_px: 0,
                    height_px: 0,
                    width_mm: 0,
                    height_mm: 0,
                },
                pending_mhz: 0,
                current: None,
            });
        }

        fn report(&mut self) {
            let mut modes: Vec<_> = self
                .outputs
                .iter()
                .filter_map(|(&id, output)| {
                    output
                        .current
                        .map(|(panel, mhz)| OutputMode { id, panel, mhz })
                })
                .collect();
            modes.sort_unstable_by_key(|mode| mode.id);
            if modes != self.reported {
                self.reported = modes.clone();
                (self.on_outputs)(modes);
            }
        }
    }

    impl<F: Fn(Vec<OutputMode>) + 'static> Dispatch<wl_registry::WlRegistry, GlobalListContents>
        for Outputs<F>
    {
        fn event(
            state: &mut Self,
            registry: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            match event {
                wl_registry::Event::Global {
                    name,
                    interface,
                    version,
                } if interface == "wl_output" => {
                    state.bind(registry, name, version, qh);
                }
                wl_registry::Event::GlobalRemove { name } => {
                    if let Some(removed) = state.outputs.remove(&name) {
                        if removed.proxy.version() >= 3 {
                            removed.proxy.release();
                        }
                        state.report();
                    }
                }
                _ => {}
            }
        }
    }

    impl<F: Fn(Vec<OutputMode>) + 'static> Dispatch<wl_output::WlOutput, u32> for Outputs<F> {
        fn event(
            state: &mut Self,
            output: &wl_output::WlOutput,
            event: wl_output::Event,
            name: &u32,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let Some(data) = state.outputs.get_mut(name) else {
                return;
            };
            if data.proxy.id() != output.id() {
                return;
            }
            let done = matches!(event, wl_output::Event::Done) || output.version() < 2;
            match event {
                wl_output::Event::Geometry {
                    physical_width,
                    physical_height,
                    ..
                } => {
                    data.pending_panel.width_mm = physical_width;
                    data.pending_panel.height_mm = physical_height;
                }
                wl_output::Event::Mode {
                    flags,
                    width,
                    height,
                    refresh,
                } => {
                    let current = flags
                        .into_result()
                        .is_ok_and(|f| f.contains(wl_output::Mode::Current));
                    if current {
                        data.pending_mhz = refresh;
                        data.pending_panel.width_px = width;
                        data.pending_panel.height_px = height;
                    }
                }
                _ => {}
            }
            if done && data.pending_panel.width_px > 0 && data.pending_panel.height_px > 0 {
                data.current = Some((data.pending_panel, data.pending_mhz));
                state.report();
            }
        }
    }

    pub fn run<F: Fn(Vec<OutputMode>) + Send + 'static>(on_outputs: F) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<Outputs<F>>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let mut state = Outputs {
            outputs: HashMap::new(),
            reported: Vec::new(),
            on_outputs,
        };
        let wanted: Vec<(u32, u32)> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|g| g.interface == "wl_output")
                .map(|g| (g.name, g.version))
                .collect()
        });
        for (name, version) in wanted {
            state.bind(globals.registry(), name, version, &qh);
        }
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        while queue.blocking_dispatch(&mut state).is_ok() {}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_millihertz() {
        assert_eq!(refresh_hz(60020), Some(60.02));
        assert_eq!(refresh_hz(143981), Some(143.981));
    }

    #[test]
    fn ignores_unknown_rates() {
        assert_eq!(refresh_hz(0), None);
        assert_eq!(refresh_hz(-1), None);
    }

    #[test]
    fn size_and_refresh_come_from_the_same_output() {
        let panel = |size| Panel {
            width_px: size,
            height_px: size,
            width_mm: 0,
            height_mm: 0,
        };
        let modes = [
            OutputMode {
                id: 1,
                panel: panel(1000),
                mhz: 144_000,
            },
            OutputMode {
                id: 2,
                panel: panel(2000),
                mhz: 60_000,
            },
        ];
        let active = choose_output(&modes, Some(1)).unwrap();
        assert_eq!((active.panel.width_px, active.hz()), (1000, Some(144.0)));
        let fallback = choose_output(&modes, None).unwrap();
        assert_eq!((fallback.panel.width_px, fallback.hz()), (2000, Some(60.0)));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod compositor_tests {
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn reads_the_refresh_rate_from_a_running_compositor() {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            eprintln!("skipped: no Wayland compositor to ask");
            return;
        }
        let (tx, rx) = mpsc::channel();
        super::watch_wayland(move |outputs| {
            if let Some(hz) = super::choose_output(&outputs, None).and_then(|mode| mode.hz()) {
                let _ = tx.send(hz);
            }
        });
        let hz = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the compositor reported no refresh rate");
        assert!(
            (24.0..=1000.0).contains(&hz),
            "implausible refresh rate {hz}"
        );
        eprintln!("compositor refresh rate: {hz} Hz");
    }
}
