#[cfg(any(target_os = "linux", test))]
pub fn refresh_hz(current_mhz: impl IntoIterator<Item = i32>) -> Option<f64> {
    current_mhz
        .into_iter()
        .filter(|m| *m > 0)
        .map(|m| m as f64 / 1000.0)
        .reduce(f64::max)
}

#[cfg(target_os = "linux")]
pub fn watch_wayland(on_rate: impl Fn(f64) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("animeos-outputs".into())
        .spawn(move || {
            if let Err(e) = linux::run(on_rate) {
                eprintln!("animeos: cannot read the display refresh rate: {e}");
            }
        });
    if let Err(e) = spawned {
        eprintln!("animeos: cannot start the output watcher: {e}");
    }
}

#[cfg(not(target_os = "linux"))]
pub fn watch_wayland(_on_rate: impl Fn(f64) + Send + 'static) {}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;

    use wayland_client::backend::ObjectId;
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_output, wl_registry};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

    use super::refresh_hz;

    const OUTPUT_VERSION: u32 = 3;

    struct Outputs<F: Fn(f64)> {
        current_mhz: HashMap<ObjectId, i32>,
        reported: Option<f64>,
        on_rate: F,
    }

    impl<F: Fn(f64)> Outputs<F> {
        fn report(&mut self) {
            let hz = refresh_hz(self.current_mhz.values().copied());
            if hz.is_some() && hz != self.reported {
                self.reported = hz;
                if let Some(hz) = hz {
                    (self.on_rate)(hz);
                }
            }
        }
    }

    impl<F: Fn(f64)> Dispatch<wl_registry::WlRegistry, GlobalListContents> for Outputs<F> {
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

    impl<F: Fn(f64)> Dispatch<wl_output::WlOutput, ()> for Outputs<F> {
        fn event(
            state: &mut Self,
            output: &wl_output::WlOutput,
            event: wl_output::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_output::Event::Mode { flags, refresh, .. } => {
                    let current = flags
                        .into_result()
                        .is_ok_and(|f| f.contains(wl_output::Mode::Current));
                    if current {
                        state.current_mhz.insert(output.id(), refresh);
                    }
                }
                wl_output::Event::Done => state.report(),
                _ => {}
            }
        }
    }

    pub fn run<F: Fn(f64) + Send + 'static>(on_rate: F) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<Outputs<F>>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let mut state = Outputs {
            current_mhz: HashMap::new(),
            reported: None,
            on_rate,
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
        super::watch_wayland(move |hz| {
            let _ = tx.send(hz);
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
