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
                let answers = probe_all(&CODECS);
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
fn probe_all(codecs: &[(&'static str, i32)]) -> Vec<(&'static str, Option<bool>)> {
    let mut answers: Vec<(&'static str, Option<bool>)> =
        codecs.iter().map(|&(key, _)| (key, None)).collect();
    let Ok(nodes) = std::fs::read_dir("/dev/dri") else {
        return answers;
    };
    let (drm, va) = unsafe {
        let Ok(drm) = libloading::Library::new("libva-drm.so.2") else {
            return answers;
        };
        let Ok(va) = libloading::Library::new("libva.so.2") else {
            return answers;
        };
        (drm, va)
    };
    for node in nodes
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
    {
        if answers.iter().all(|(_, ans)| *ans == Some(true)) {
            break;
        }
        let Ok(render) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(node.path())
        else {
            continue;
        };
        vaapi_probe_node(&drm, &va, &render, codecs, &mut answers);
    }
    answers
}

#[cfg(not(target_os = "linux"))]
fn probe_all(codecs: &[(&'static str, i32)]) -> Vec<(&'static str, Option<bool>)> {
    codecs.iter().map(|&(key, _)| (key, None)).collect()
}

#[cfg(target_os = "linux")]
fn vaapi_probe_node(
    drm: &libloading::Library,
    va: &libloading::Library,
    render: &std::fs::File,
    codecs: &[(&'static str, i32)],
    answers: &mut [(&'static str, Option<bool>)],
) {
    use std::ffi::c_void;
    use std::os::fd::AsRawFd;
    use std::os::raw::c_int;

    type Display = *mut c_void;
    unsafe {
        let Ok(get_display): Result<libloading::Symbol<unsafe extern "C" fn(c_int) -> Display>, _> =
            drm.get(b"vaGetDisplayDRM\0")
        else {
            return;
        };
        let Ok(initialize): Result<
            libloading::Symbol<unsafe extern "C" fn(Display, *mut c_int, *mut c_int) -> c_int>,
            _,
        > = va.get(b"vaInitialize\0") else {
            return;
        };
        let Ok(entry_points): Result<
            libloading::Symbol<
                unsafe extern "C" fn(Display, c_int, *mut c_int, *mut c_int) -> c_int,
            >,
            _,
        > = va.get(b"vaQueryConfigEntrypoints\0") else {
            return;
        };
        let Ok(terminate): Result<libloading::Symbol<unsafe extern "C" fn(Display) -> c_int>, _> =
            va.get(b"vaTerminate\0")
        else {
            return;
        };
        let Ok(max_entry_points): Result<
            libloading::Symbol<unsafe extern "C" fn(Display) -> c_int>,
            _,
        > = va.get(b"vaMaxNumEntrypoints\0") else {
            return;
        };

        let display = get_display(render.as_raw_fd());
        if display.is_null() {
            return;
        }
        let (mut major, mut minor) = (0, 0);
        if initialize(display, &mut major, &mut minor) != 0 {
            terminate(display);
            return;
        }
        let max = usize::try_from(max_entry_points(display))
            .unwrap_or(0)
            .max(1);
        let mut found = vec![0 as c_int; max];
        for (idx, &(_, profile)) in codecs.iter().enumerate() {
            if answers[idx].1 == Some(true) {
                continue;
            }
            let mut count: c_int = 0;
            let status = entry_points(display, profile, found.as_mut_ptr(), &mut count);
            if status != 0 {
                answers[idx].1 = Some(false);
            } else {
                let count = usize::try_from(count).unwrap_or(0).min(found.len());
                if found[..count].contains(&ENTRYPOINT_VLD) {
                    answers[idx].1 = Some(true);
                } else {
                    answers[idx].1 = Some(false);
                }
            }
        }
        terminate(display);
    }
}
