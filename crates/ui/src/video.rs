use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};
use std::num::NonZeroU32;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use mio_player::{GlResolver, NativeDisplay, Player};
use slint::{ComponentHandle, GraphicsAPI};

use crate::AppWindow;
use crate::metrics::Counters;

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_RGBA: u32 = 0x1908;
const GL_RGBA8: i32 = 0x8058;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_LINEAR: i32 = 0x2601;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_BINDING: u32 = 0x8CA6;

type Loader<'a> = dyn Fn(&CStr) -> *const c_void + 'a;

struct Gl {
    gen_textures: unsafe extern "system" fn(i32, *mut u32),
    delete_textures: unsafe extern "system" fn(i32, *const u32),
    bind_texture: unsafe extern "system" fn(u32, u32),
    tex_image_2d: unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
    tex_parameteri: unsafe extern "system" fn(u32, u32, i32),
    gen_framebuffers: unsafe extern "system" fn(i32, *mut u32),
    delete_framebuffers: unsafe extern "system" fn(i32, *const u32),
    bind_framebuffer: unsafe extern "system" fn(u32, u32),
    framebuffer_texture_2d: unsafe extern "system" fn(u32, u32, u32, u32, i32),
    get_integerv: unsafe extern "system" fn(u32, *mut i32),
}

fn sym<T: Copy>(get: &Loader, name: &CStr) -> Option<T> {
    let p = get(name);
    if p.is_null() {
        return None;
    }
    Some(unsafe { std::mem::transmute_copy::<*const c_void, T>(&p) })
}

impl Gl {
    fn load(get: &Loader) -> Option<Self> {
        Some(Self {
            gen_textures: sym(get, c"glGenTextures")?,
            delete_textures: sym(get, c"glDeleteTextures")?,
            bind_texture: sym(get, c"glBindTexture")?,
            tex_image_2d: sym(get, c"glTexImage2D")?,
            tex_parameteri: sym(get, c"glTexParameteri")?,
            gen_framebuffers: sym(get, c"glGenFramebuffers")?,
            delete_framebuffers: sym(get, c"glDeleteFramebuffers")?,
            bind_framebuffer: sym(get, c"glBindFramebuffer")?,
            framebuffer_texture_2d: sym(get, c"glFramebufferTexture2D")?,
            get_integerv: sym(get, c"glGetIntegerv")?,
        })
    }
}

struct Target {
    tex: u32,
    fbo: u32,
    w: u32,
    h: u32,
    drawn: bool,
}

impl Target {
    fn new(gl: &Gl, w: u32, h: u32) -> Self {
        let (mut tex, mut fbo) = (0u32, 0u32);
        unsafe {
            (gl.gen_textures)(1, &mut tex);
            (gl.bind_texture)(GL_TEXTURE_2D, tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8,
                w as i32,
                h as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            (gl.gen_framebuffers)(1, &mut fbo);
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, fbo);
            (gl.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                tex,
                0,
            );
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
        }
        Self {
            tex,
            fbo,
            w,
            h,
            drawn: false,
        }
    }

    fn free(&self, gl: &Gl) {
        unsafe {
            (gl.delete_framebuffers)(1, &self.fbo);
            (gl.delete_textures)(1, &self.tex);
        }
    }
}

/// Slint's `get_proc_address` only lives while its rendering notifier runs, so it is used during
/// setup only; names mpv asks for later come from what setup resolved, or are missing.
#[derive(Default)]
struct Resolve {
    loader: Mutex<Option<*const Loader<'static>>>,
    seen: Mutex<HashMap<CString, usize>>,
}

// SAFETY: the loader pointer is only dereferenced while `Video::setup` runs, on the thread that
// called it; afterwards it is None and only the plain addresses in `seen` are read.
unsafe impl Send for Resolve {}
unsafe impl Sync for Resolve {}

impl Resolve {
    fn get(&self, name: &CStr) -> *const c_void {
        let mut seen = self.seen.lock().unwrap();
        if let Some(&at) = seen.get(name) {
            return at as *const c_void;
        }
        let Some(loader) = *self.loader.lock().unwrap() else {
            return std::ptr::null();
        };
        // SAFETY: see the impl Send note; the loader is still borrowed from Slint here.
        let at = unsafe { (*loader)(name) };
        seen.insert(name.to_owned(), at as usize);
        at
    }
}

pub struct Video {
    gl: Gl,
    target: Option<Target>,
    was_visible: bool,
}

impl Video {
    pub fn setup(
        api: &GraphicsAPI<'_>,
        player: &Player,
        display: impl FnOnce() -> NativeDisplay,
    ) -> Result<Self, String> {
        let GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
            return Err("Slint is not using OpenGL".into());
        };
        let loader: &Loader = get_proc_address;
        let gl = Gl::load(loader).ok_or("a required OpenGL function is missing")?;
        // SAFETY: the 'static is a lie that `Resolve` keeps: the pointer is cleared before return.
        let ptr: *const Loader<'static> = unsafe {
            std::mem::transmute::<*const Loader<'_>, *const Loader<'static>>(
                loader as *const Loader,
            )
        };
        let resolve = Arc::new(Resolve::default());
        *resolve.loader.lock().unwrap() = Some(ptr);
        let resolver: GlResolver = {
            let resolve = resolve.clone();
            Arc::new(move |name: &CStr| resolve.get(name))
        };
        let created = player.create_render_context(resolver, display());
        *resolve.loader.lock().unwrap() = None;
        created.map_err(|e| format!("{e:#}"))?;
        Ok(Self {
            gl,
            target: None,
            was_visible: false,
        })
    }

    pub fn before_rendering(&mut self, ui: &AppWindow, player: &Player, counters: &Counters) {
        counters.ui_passes.fetch_add(1, Ordering::Relaxed);
        let visible = ui.get_player_screen();
        let entered = visible && !self.was_visible;
        self.was_visible = visible;
        if !visible {
            return;
        }
        let size = ui.window().size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let gl = &self.gl;
        if self
            .target
            .as_ref()
            .is_none_or(|t| (t.w, t.h) != (size.width, size.height))
        {
            if let Some(old) = self.target.take() {
                old.free(gl);
            }
            let target = Target::new(gl, size.width, size.height);
            let image = unsafe {
                slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(
                    NonZeroU32::new(target.tex).expect("texture id"),
                    [size.width, size.height].into(),
                )
                .build()
            };
            ui.global::<crate::Player>().set_video(image);
            self.target = Some(target);
        }
        let Some(target) = self.target.as_mut() else {
            return;
        };
        if player.frame_pending() || !target.drawn || entered {
            target.drawn = true;
            let mut saved = 0i32;
            unsafe { (gl.get_integerv)(GL_FRAMEBUFFER_BINDING, &mut saved) };
            player.render(target.fbo as i32, target.w as i32, target.h as i32);
            unsafe { (gl.bind_framebuffer)(GL_FRAMEBUFFER, saved as u32) };
            counters.video_draws.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn teardown(&mut self, player: &Player) {
        player.destroy_render_context();
        if let Some(target) = self.target.take() {
            target.free(&self.gl);
        }
    }
}
