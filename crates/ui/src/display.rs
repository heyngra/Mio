#[cfg(any(target_os = "linux", test))]
pub fn refresh_hz(current_mhz: impl IntoIterator<Item = i32>) -> Option<f64> {
    current_mhz
        .into_iter()
        .filter(|m| *m > 0)
        .map(|m| m as f64 / 1000.0)
        .reduce(f64::max)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panel {
    pub width_px: i32,
    pub height_px: i32,
    pub width_mm: i32,
    pub height_mm: i32,
}

#[cfg(target_os = "linux")]
pub fn watch_wayland(
    on_rate: impl Fn(f64) + Send + 'static,
    on_panel: impl Fn(Panel) + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("mio-outputs".into())
        .spawn(move || {
            if let Err(e) = linux::run(on_rate, on_panel) {
                eprintln!("mio: cannot read the display refresh rate: {e}");
            }
        });
    if let Err(e) = spawned {
        eprintln!("mio: cannot start the output watcher: {e}");
    }
}

#[cfg(not(target_os = "linux"))]
pub fn watch_wayland(
    _on_rate: impl Fn(f64) + Send + 'static,
    _on_panel: impl Fn(Panel) + Send + 'static,
) {
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;

    use wayland_client::backend::ObjectId;
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_output, wl_registry};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

    use super::{Panel, refresh_hz};

    const OUTPUT_VERSION: u32 = 3;

    struct Outputs<F: Fn(f64), P: Fn(Panel)> {
        current_mhz: HashMap<ObjectId, i32>,
        sizes: HashMap<ObjectId, Panel>,
        reported: Option<f64>,
        reported_panel: Option<Panel>,
        on_rate: F,
        on_panel: P,
    }

    impl<F: Fn(f64), P: Fn(Panel)> Outputs<F, P> {
        fn report(&mut self) {
            let hz = refresh_hz(self.current_mhz.values().copied());
            if hz.is_some() && hz != self.reported {
                self.reported = hz;
                if let Some(hz) = hz {
                    (self.on_rate)(hz);
                }
            }
            let panel = self
                .sizes
                .values()
                .filter(|p| p.width_px > 0)
                .max_by_key(|p| p.width_px * p.height_px)
                .copied();
            if panel.is_some() && panel != self.reported_panel {
                self.reported_panel = panel;
                if let Some(panel) = panel {
                    (self.on_panel)(panel);
                }
            }
        }
    }

    impl<F: Fn(f64), P: Fn(Panel)> Dispatch<wl_registry::WlRegistry, GlobalListContents>
        for Outputs<F, P>
    {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl<F: Fn(f64), P: Fn(Panel)> Dispatch<wl_output::WlOutput, ()> for Outputs<F, P> {
        fn event(
            state: &mut Self,
            output: &wl_output::WlOutput,
            event: wl_output::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_output::Event::Geometry {
                    physical_width,
                    physical_height,
                    ..
                } => {
                    let panel = state.sizes.entry(output.id()).or_insert(Panel {
                        width_px: 0,
                        height_px: 0,
                        width_mm: 0,
                        height_mm: 0,
                    });
                    panel.width_mm = physical_width;
                    panel.height_mm = physical_height;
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
                        state.current_mhz.insert(output.id(), refresh);
                        let panel = state.sizes.entry(output.id()).or_insert(Panel {
                            width_px: 0,
                            height_px: 0,
                            width_mm: 0,
                            height_mm: 0,
                        });
                        panel.width_px = width;
                        panel.height_px = height;
                    }
                }
                wl_output::Event::Done => state.report(),
                _ => {}
            }
        }
    }

    pub fn run<F: Fn(f64) + Send + 'static, P: Fn(Panel) + Send + 'static>(
        on_rate: F,
        on_panel: P,
    ) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<Outputs<F, P>>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let mut state = Outputs {
            current_mhz: HashMap::new(),
            sizes: HashMap::new(),
            reported: None,
            reported_panel: None,
            on_rate,
            on_panel,
        };
        let wanted: Vec<(u32, u32)> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|g| g.interface == "wl_output")
                .map(|g| (g.name, g.version))
                .collect()
        });
        let outputs: Vec<wl_output::WlOutput> = wanted
            .into_iter()
            .map(|(name, version)| {
                globals.registry().bind::<wl_output::WlOutput, _, _>(
                    name,
                    version.min(OUTPUT_VERSION),
                    &qh,
                    (),
                )
            })
            .collect();
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        while queue.blocking_dispatch(&mut state).is_ok() {}
        drop(outputs);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_millihertz() {
        assert_eq!(refresh_hz([60020]), Some(60.02));
        assert_eq!(refresh_hz([143981]), Some(143.981));
    }

    #[test]
    fn ignores_unknown_rates_and_picks_the_fastest_output() {
        assert_eq!(refresh_hz([0]), None);
        assert_eq!(refresh_hz([]), None);
        assert_eq!(refresh_hz([-1, 59940]), Some(59.94));
        assert_eq!(refresh_hz([60000, 144000]), Some(144.0));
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
        super::watch_wayland(
            move |hz| {
                let _ = tx.send(hz);
            },
            |_| {},
        );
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
