use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result, bail};
use libloading::Library;

type Handle = *mut c_void;
type GetProcAddress = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type Callback = unsafe extern "C" fn(*mut c_void);

const FORMAT_NONE: c_int = 0;
const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;
const FORMAT_STRING: c_int = 1;

const RENDER_PARAM_API_TYPE: c_int = 1;
const RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const RENDER_PARAM_OPENGL_FBO: c_int = 3;
const RENDER_PARAM_FLIP_Y: c_int = 4;
const RENDER_PARAM_X11_DISPLAY: c_int = 8;
const RENDER_PARAM_WL_DISPLAY: c_int = 9;
const RENDER_PARAM_ADVANCED_CONTROL: c_int = 10;
const RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;

const EVENT_SHUTDOWN: c_int = 1;
const EVENT_LOG_MESSAGE: c_int = 2;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PLAYBACK_RESTART: c_int = 21;
const EVENT_PROPERTY_CHANGE: c_int = 22;

const END_FILE_REASON_EOF: c_int = 0;
const END_FILE_REASON_ERROR: c_int = 4;

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct OpenGlInitParams {
    get_proc_address: GetProcAddress,
    get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
struct OpenGlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[repr(C)]
struct RawEvent {
    id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct EventLogMessage {
    prefix: *const c_char,
    level: *const c_char,
    text: *const c_char,
}

#[repr(C)]
struct EventEndFile {
    reason: c_int,
    error: c_int,
}

macro_rules! api {
    ($($name:ident: $ty:ty),* $(,)?) => {
        struct Api { $($name: $ty),* }

        impl Api {
            unsafe fn load(lib: &Library) -> Result<Self> {
                Ok(Self { $(
                    $name: *unsafe { lib.get::<$ty>(concat!(stringify!($name), "\0").as_bytes()) }
                        .with_context(|| concat!("libmpv is missing ", stringify!($name)))?,
                )* })
            }
        }
    };
}

api! {
    mpv_create: unsafe extern "C" fn() -> Handle,
    mpv_initialize: unsafe extern "C" fn(Handle) -> c_int,
    mpv_terminate_destroy: unsafe extern "C" fn(Handle),
    mpv_set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    mpv_set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    mpv_command: unsafe extern "C" fn(Handle, *mut *const c_char) -> c_int,
    mpv_observe_property: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    mpv_get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    mpv_free: unsafe extern "C" fn(*mut c_void),
    mpv_wait_event: unsafe extern "C" fn(Handle, f64) -> *mut RawEvent,
    mpv_set_wakeup_callback: unsafe extern "C" fn(Handle, Option<Callback>, *mut c_void),
    mpv_wakeup: unsafe extern "C" fn(Handle),
    mpv_request_log_messages: unsafe extern "C" fn(Handle, *const c_char) -> c_int,
    mpv_error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    mpv_render_context_create:
        unsafe extern "C" fn(*mut *mut c_void, Handle, *mut RenderParam) -> c_int,
    mpv_render_context_set_update_callback:
        unsafe extern "C" fn(*mut c_void, Option<Callback>, *mut c_void),
    mpv_render_context_update: unsafe extern "C" fn(*mut c_void) -> u64,
    mpv_render_context_render: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    mpv_render_context_free: unsafe extern "C" fn(*mut c_void),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    F64(f64),
    Bool(bool),
    Str(String),
    Unavailable,
}

#[derive(Debug)]
pub enum Event {
    Property { name: String, value: Value },
    Log(String),
    FileLoaded,
    PlaybackRestart,
    EndFile { eof: bool, error: Option<String> },
    Shutdown,
}

type Notify = Box<dyn Fn() + Send + Sync>;

pub type GlResolver = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

#[derive(Clone, Copy)]
pub enum NativeDisplay {
    None,
    Wayland(*mut c_void),
    X11(*mut c_void),
}

pub struct Player {
    api: Api,
    handle: Handle,
    render: RwLock<*mut c_void>,
    #[allow(clippy::vec_box, dead_code)]
    notifiers: Mutex<Vec<Box<Notify>>>,
    render_notifier: Mutex<Option<Box<Notify>>>,
    resolver: Mutex<Option<Box<GlResolver>>>,
    _lib: Library,
}

unsafe impl Send for Player {}
unsafe impl Sync for Player {}

fn candidate_libraries() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os("LIBMPV_PATH") {
        out.push(PathBuf::from(p));
    }
    let names: &[&str] = if cfg!(windows) {
        &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll", "libmpv.dll"]
    } else if cfg!(target_os = "macos") {
        &["libmpv.2.dylib", "libmpv.dylib"]
    } else {
        &["libmpv.so.2", "libmpv.so.1", "libmpv.so"]
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        out.extend(names.iter().map(|n| dir.join(n)));
    }
    out.extend(names.iter().map(PathBuf::from));
    out
}

unsafe extern "C" fn trampoline(data: *mut c_void) {
    let notify = unsafe { &*(data as *const Notify) };
    notify();
}

impl Player {
    pub fn new() -> Result<Self> {
        let mut last_err = None;
        let mut lib = None;
        for path in candidate_libraries() {
            match unsafe { Library::new(&path) } {
                Ok(l) => {
                    lib = Some(l);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let Some(lib) = lib else {
            bail!(
                "could not load libmpv (set LIBMPV_PATH): {}",
                last_err.map(|e| e.to_string()).unwrap_or_default()
            );
        };
        let api = unsafe { Api::load(&lib)? };
        let handle = unsafe { (api.mpv_create)() };
        if handle.is_null() {
            bail!("mpv_create failed");
        }
        Ok(Self {
            api,
            handle,
            render: RwLock::new(ptr::null_mut()),
            notifiers: Mutex::new(Vec::new()),
            render_notifier: Mutex::new(None),
            resolver: Mutex::new(None),
            _lib: lib,
        })
    }

    fn check(&self, code: c_int, what: &str) -> Result<()> {
        if code < 0 {
            let msg = unsafe { CStr::from_ptr((self.api.mpv_error_string)(code)) };
            bail!("{what}: {}", msg.to_string_lossy());
        }
        Ok(())
    }

    pub fn headless_defaults(&self) -> Result<()> {
        for (name, value) in [
            ("terminal", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("osc", "no"),
        ] {
            self.set_option(name, value)?;
        }
        Ok(())
    }

    pub fn set_option(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        let rc = unsafe { (self.api.mpv_set_option_string)(self.handle, n.as_ptr(), v.as_ptr()) };
        self.check(rc, &format!("option {name}={value}"))
    }

    pub fn set_property(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        let rc = unsafe { (self.api.mpv_set_property_string)(self.handle, n.as_ptr(), v.as_ptr()) };
        self.check(rc, &format!("property {name}={value}"))
    }

    pub fn initialize(&self) -> Result<()> {
        self.check(
            unsafe { (self.api.mpv_initialize)(self.handle) },
            "mpv_initialize",
        )?;
        let level = CString::new(std::env::var("MIO_MPV_LOG").unwrap_or_else(|_| "warn".into()))?;
        unsafe { (self.api.mpv_request_log_messages)(self.handle, level.as_ptr()) };
        Ok(())
    }

    pub fn log_level(&self, level: &str) -> Result<()> {
        let level = CString::new(level)?;
        let rc = unsafe { (self.api.mpv_request_log_messages)(self.handle, level.as_ptr()) };
        self.check(rc, "mpv_request_log_messages")
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        let owned: Vec<CString> = args
            .iter()
            .map(|a| CString::new(*a))
            .collect::<Result<_, _>>()?;
        self.command_c(&owned, args.first().copied().unwrap_or(""))
    }

    pub fn command_os(&self, args: &[&std::ffi::OsStr]) -> Result<()> {
        let bytes = |arg: &std::ffi::OsStr| -> Result<CString> {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                Ok(CString::new(arg.as_bytes())?)
            }
            #[cfg(not(unix))]
            Ok(CString::new(
                arg.to_str().context("invalid UTF-8 in mpv argument")?,
            )?)
        };
        let owned = args
            .iter()
            .map(|arg| bytes(arg))
            .collect::<Result<Vec<_>>>()?;
        self.command_c(
            &owned,
            args.first().and_then(|arg| arg.to_str()).unwrap_or(""),
        )
    }

    fn command_c(&self, owned: &[CString], name: &str) -> Result<()> {
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        let rc = unsafe { (self.api.mpv_command)(self.handle, ptrs.as_mut_ptr()) };
        self.check(rc, &format!("command {name}"))
    }

    pub fn observe(&self, name: &str, id: u64, kind: ObserveKind) -> Result<()> {
        let n = CString::new(name)?;
        let format = match kind {
            ObserveKind::F64 => FORMAT_DOUBLE,
            ObserveKind::Bool => FORMAT_FLAG,
            ObserveKind::String => FORMAT_STRING,
            ObserveKind::None => FORMAT_NONE,
        };
        let rc = unsafe { (self.api.mpv_observe_property)(self.handle, id, n.as_ptr(), format) };
        self.check(rc, &format!("observe {name}"))
    }

    pub fn get_f64(&self, name: &str) -> Option<f64> {
        let n = CString::new(name).ok()?;
        let mut v = 0f64;
        let rc = unsafe {
            (self.api.mpv_get_property)(
                self.handle,
                n.as_ptr(),
                FORMAT_DOUBLE,
                &mut v as *mut f64 as *mut c_void,
            )
        };
        (rc >= 0).then_some(v)
    }

    pub fn get_string(&self, name: &str) -> Option<String> {
        let n = CString::new(name).ok()?;
        let mut s: *mut c_char = ptr::null_mut();
        let rc = unsafe {
            (self.api.mpv_get_property)(
                self.handle,
                n.as_ptr(),
                FORMAT_STRING,
                &mut s as *mut _ as *mut c_void,
            )
        };
        if rc < 0 || s.is_null() {
            return None;
        }
        let out = unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned();
        unsafe { (self.api.mpv_free)(s as *mut c_void) };
        Some(out)
    }

    pub fn wakeup(&self) {
        unsafe { (self.api.mpv_wakeup)(self.handle) };
    }

    pub fn wait_events(&self, timeout: f64, mut f: impl FnMut(Event)) {
        let mut timeout = timeout;
        loop {
            let ev = unsafe { &*(self.api.mpv_wait_event)(self.handle, timeout) };
            timeout = 0.0;
            let decoded = match ev.id {
                0 => break,
                EVENT_SHUTDOWN => Event::Shutdown,
                EVENT_FILE_LOADED => Event::FileLoaded,
                EVENT_PLAYBACK_RESTART => Event::PlaybackRestart,
                EVENT_LOG_MESSAGE if !ev.data.is_null() => {
                    let m = unsafe { &*(ev.data as *const EventLogMessage) };
                    let (p, t) = unsafe { (cstr(m.prefix), cstr(m.text)) };
                    Event::Log(format!("[{p}] {}", t.trim_end()))
                }
                EVENT_END_FILE if !ev.data.is_null() => {
                    let e = unsafe { &*(ev.data as *const EventEndFile) };
                    let error = (e.reason == END_FILE_REASON_ERROR).then(|| {
                        let msg = unsafe { CStr::from_ptr((self.api.mpv_error_string)(e.error)) };
                        msg.to_string_lossy().into_owned()
                    });
                    Event::EndFile {
                        eof: e.reason == END_FILE_REASON_EOF,
                        error,
                    }
                }
                EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                    let p = unsafe { &*(ev.data as *const EventProperty) };
                    let name = unsafe { cstr(p.name) };
                    let value = if p.data.is_null() {
                        Value::Unavailable
                    } else {
                        match p.format {
                            FORMAT_DOUBLE => Value::F64(unsafe { *(p.data as *const f64) }),
                            FORMAT_FLAG => Value::Bool(unsafe { *(p.data as *const c_int) } != 0),
                            FORMAT_STRING => {
                                Value::Str(unsafe { cstr(*(p.data as *const *const c_char)) })
                            }
                            _ => Value::Unavailable,
                        }
                    };
                    Event::Property { name, value }
                }
                _ => continue,
            };
            f(decoded);
        }
    }

    pub fn create_render_context(
        &self,
        get_proc_address: GlResolver,
        display: NativeDisplay,
        on_update: impl Fn() + Send + Sync + 'static,
    ) -> Result<()> {
        unsafe extern "C" fn resolve(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
            let f = unsafe { &*(ctx as *const GlResolver) };
            f(unsafe { CStr::from_ptr(name) }) as *mut c_void
        }

        let mut guard = self.render.write().unwrap();
        if !guard.is_null() {
            let old = *guard;
            *guard = ptr::null_mut();
            unsafe {
                (self.api.mpv_render_context_set_update_callback)(old, None, ptr::null_mut());
                (self.api.mpv_render_context_free)(old);
            }
            *self.render_notifier.lock().unwrap() = None;
        }

        let resolver = Box::new(get_proc_address);
        let resolver_ctx = &*resolver as *const GlResolver as *mut c_void;
        *self.resolver.lock().unwrap() = Some(resolver);
        let mut init = OpenGlInitParams {
            get_proc_address: resolve,
            get_proc_address_ctx: resolver_ctx,
        };
        let api_type = CString::new("opengl")?;
        let mut advanced: c_int = 1;
        let mut params = vec![
            RenderParam {
                kind: RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            RenderParam {
                kind: RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: &mut init as *mut _ as *mut c_void,
            },
            RenderParam {
                kind: RENDER_PARAM_ADVANCED_CONTROL,
                data: &mut advanced as *mut _ as *mut c_void,
            },
        ];
        match display {
            NativeDisplay::Wayland(d) => params.push(RenderParam {
                kind: RENDER_PARAM_WL_DISPLAY,
                data: d,
            }),
            NativeDisplay::X11(d) => params.push(RenderParam {
                kind: RENDER_PARAM_X11_DISPLAY,
                data: d,
            }),
            NativeDisplay::None => {}
        }
        params.push(RenderParam {
            kind: 0,
            data: ptr::null_mut(),
        });
        let mut ctx: *mut c_void = ptr::null_mut();
        let rc = unsafe {
            (self.api.mpv_render_context_create)(&mut ctx, self.handle, params.as_mut_ptr())
        };
        self.check(rc, "mpv_render_context_create")?;

        let boxed: Box<Notify> = Box::new(Box::new(on_update));
        let data = &*boxed as *const Notify as *mut c_void;
        *self.render_notifier.lock().unwrap() = Some(boxed);
        unsafe { (self.api.mpv_render_context_set_update_callback)(ctx, Some(trampoline), data) };
        *guard = ctx;
        Ok(())
    }

    pub fn render(&self, fbo: i32, width: i32, height: i32) {
        let guard = self.render.read().unwrap();
        let ctx = *guard;
        if ctx.is_null() {
            return;
        }
        unsafe { (self.api.mpv_render_context_update)(ctx) };

        let mut target = OpenGlFbo {
            fbo,
            w: width,
            h: height,
            internal_format: 0,
        };
        let mut flip: c_int = (fbo == 0) as c_int;
        let mut no_block: c_int = 0;
        let mut params = [
            RenderParam {
                kind: RENDER_PARAM_OPENGL_FBO,
                data: &mut target as *mut _ as *mut c_void,
            },
            RenderParam {
                kind: RENDER_PARAM_FLIP_Y,
                data: &mut flip as *mut _ as *mut c_void,
            },
            RenderParam {
                kind: RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: &mut no_block as *mut _ as *mut c_void,
            },
            RenderParam {
                kind: 0,
                data: ptr::null_mut(),
            },
        ];
        unsafe { (self.api.mpv_render_context_render)(ctx, params.as_mut_ptr()) };
    }

    pub fn destroy_render_context(&self) {
        let mut guard = self.render.write().unwrap();
        let ctx = *guard;
        if !ctx.is_null() {
            *guard = ptr::null_mut();
            unsafe {
                (self.api.mpv_render_context_set_update_callback)(ctx, None, ptr::null_mut());
                (self.api.mpv_render_context_free)(ctx);
            }
            *self.render_notifier.lock().unwrap() = None;
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.destroy_render_context();
        unsafe {
            (self.api.mpv_set_wakeup_callback)(self.handle, None, ptr::null_mut());
            (self.api.mpv_terminate_destroy)(self.handle);
        }
    }
}

pub enum ObserveKind {
    F64,
    Bool,
    String,
    None,
}

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}
