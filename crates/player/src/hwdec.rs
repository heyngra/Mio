use std::sync::{Once, OnceLock};

static ANSWERS: OnceLock<Vec<(&'static str, Option<bool>)>> = OnceLock::new();
static STARTED: Once = Once::new();

const AV1_PROFILE0: i32 = 32;
const HEVC_MAIN10: i32 = 18;
#[cfg(target_os = "linux")]
const ENTRYPOINT_VLD: i32 = 1;

const CODECS: [(&str, i32); 2] = [("av1", AV1_PROFILE0), ("hevc10", HEVC_MAIN10)];

pub fn start() {
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("hwdec-probe".into())
            .spawn(|| {
                let answers = CODECS
                    .iter()
                    .map(|&(key, profile)| (key, probe(profile)))
                    .collect();
                let _ = ANSWERS.set(answers);
            });
        if let Err(e) = spawned {
            eprintln!("mio: cannot start the decoding probe: {e}");
        }
    });
}

pub fn answer(key: &str) -> Option<bool> {
    ANSWERS
        .get()?
        .iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, answer)| *answer)
}

#[cfg(target_os = "linux")]
fn probe(profile: i32) -> Option<bool> {
    let nodes = std::fs::read_dir("/dev/dri").ok()?;
    let mut verdict = None;
    for node in nodes
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
    {
        let Ok(render) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(node.path())
        else {
            continue;
        };
        match vaapi_decodes(&render, profile) {
            Some(true) => return Some(true),
            Some(false) => verdict = Some(false),
            None => {}
        }
    }
    verdict
}

#[cfg(not(target_os = "linux"))]
fn probe(_profile: i32) -> Option<bool> {
    None
}

#[cfg(target_os = "linux")]
fn vaapi_decodes(render: &std::fs::File, profile: i32) -> Option<bool> {
    use std::ffi::c_void;
    use std::os::fd::AsRawFd;
    use std::os::raw::c_int;

    type Display = *mut c_void;
    unsafe {
        let drm = libloading::Library::new("libva-drm.so.2").ok()?;
        let va = libloading::Library::new("libva.so.2").ok()?;
        let get_display: libloading::Symbol<unsafe extern "C" fn(c_int) -> Display> =
            drm.get(b"vaGetDisplayDRM\0").ok()?;
        let initialize: libloading::Symbol<
            unsafe extern "C" fn(Display, *mut c_int, *mut c_int) -> c_int,
        > = va.get(b"vaInitialize\0").ok()?;
        let entry_points: libloading::Symbol<
            unsafe extern "C" fn(Display, c_int, *mut c_int, *mut c_int) -> c_int,
        > = va.get(b"vaQueryConfigEntrypoints\0").ok()?;
        let terminate: libloading::Symbol<unsafe extern "C" fn(Display) -> c_int> =
            va.get(b"vaTerminate\0").ok()?;
        let max_entry_points: libloading::Symbol<unsafe extern "C" fn(Display) -> c_int> =
            va.get(b"vaMaxNumEntrypoints\0").ok()?;

        let display = get_display(render.as_raw_fd());
        if display.is_null() {
            return None;
        }
        let (mut major, mut minor) = (0, 0);
        if initialize(display, &mut major, &mut minor) != 0 {
            terminate(display);
            return None;
        }
        let max = usize::try_from(max_entry_points(display))
            .unwrap_or(0)
            .max(1);
        let mut found = vec![0 as c_int; max];
        let mut count: c_int = 0;
        let status = entry_points(display, profile, found.as_mut_ptr(), &mut count);
        terminate(display);
        if status != 0 {
            return Some(false);
        }
        let count = usize::try_from(count).unwrap_or(0).min(found.len());
        Some(found[..count].contains(&ENTRYPOINT_VLD))
    }
}
