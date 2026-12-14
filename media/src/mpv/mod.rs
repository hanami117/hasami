//! A thin safe layer over libmpv's client and software render APIs.

pub mod ffi;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Arc;

use ffi::Lib;

/// A property value from an event or a read.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    None,
    Flag(bool),
    Int(i64),
    Double(f64),
    Str(String),
}

/// The events Hasami looks at; everything else is `Other`.
#[derive(Clone, Debug)]
pub enum Event {
    None,
    Shutdown,
    Log { prefix: String, level: String, text: String },
    CommandReply { userdata: u64, error: Option<String> },
    StartFile,
    EndFile { eof: bool, error: Option<String> },
    FileLoaded,
    VideoReconfig,
    Seek,
    PlaybackRestart,
    Property { id: u64, name: String, value: Value },
    Other(i32),
}

/// The property formats we observe.
#[derive(Clone, Copy, Debug)]
pub enum Format {
    Flag,
    Int,
    Double,
    Str,
}

impl Format {
    fn raw(self) -> c_int {
        match self {
            Format::Flag => ffi::FORMAT_FLAG,
            Format::Int => ffi::FORMAT_INT64,
            Format::Double => ffi::FORMAT_DOUBLE,
            Format::Str => ffi::FORMAT_STRING,
        }
    }
}

fn cstr(s: &str) -> CString {
    // Paths and options never hold NUL; drop any so a bad name fails in mpv, not here.
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

unsafe fn string_at(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

/// One mpv core (`mpv_handle`). The client API is thread-safe, so it is shared by `Arc`.
pub struct Handle {
    lib: &'static Lib,
    ptr: *mut ffi::mpv_handle,
}

// SAFETY: every libmpv client function may be called from any thread (client.h, "Threading").
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    /// A new, uninitialised core. Set options, then [`Handle::initialize`].
    pub fn create() -> Result<Handle, String> {
        let lib = ffi::lib()?;
        let ptr = unsafe { (lib.create)() };
        if ptr.is_null() {
            return Err("mpv_create failed".into());
        }
        Ok(Handle { lib, ptr })
    }

    fn check(&self, code: c_int, what: &str) -> Result<(), String> {
        if code >= 0 { Ok(()) } else { Err(format!("{what}: {}", self.lib.error(code))) }
    }

    pub fn set_option(&self, name: &str, value: &str) -> Result<(), String> {
        let (n, v) = (cstr(name), cstr(value));
        self.check(unsafe { (self.lib.set_option_string)(self.ptr, n.as_ptr(), v.as_ptr()) }, &format!("option {name}={value}"))
    }

    pub fn initialize(&self) -> Result<(), String> {
        self.check(unsafe { (self.lib.initialize)(self.ptr) }, "mpv_initialize")
    }

    fn with_argv<T>(args: &[&str], f: impl FnOnce(*const *const c_char) -> T) -> T {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        f(ptrs.as_ptr())
    }

    /// Runs a command and waits for mpv to take it (a seek is queued, not finished). Not for the
    /// UI thread while a file opens: use [`Handle::command_async`] there.
    pub fn command(&self, args: &[&str]) -> Result<(), String> {
        let code = Self::with_argv(args, |argv| unsafe { (self.lib.command)(self.ptr, argv) });
        self.check(code, &args.join(" "))
    }

    /// Queues a command and returns at once; the reply comes as [`Event::CommandReply`].
    pub fn command_async(&self, userdata: u64, args: &[&str]) -> Result<(), String> {
        let code = Self::with_argv(args, |argv| unsafe { (self.lib.command_async)(self.ptr, userdata, argv) });
        self.check(code, &args.join(" "))
    }

    /// Sets a property without waiting (`mpv_set_property_async`, string form).
    pub fn set_async(&self, name: &str, value: &str) -> Result<(), String> {
        let n = cstr(name);
        let v = cstr(value);
        let mut p = v.as_ptr();
        let code = unsafe { (self.lib.set_property_async)(self.ptr, 0, n.as_ptr(), ffi::FORMAT_STRING, &mut p as *mut _ as *mut c_void) };
        self.check(code, &format!("set {name}={value}"))
    }

    /// Sets a property and waits for it (tests, benchmarks).
    pub fn set(&self, name: &str, value: &str) -> Result<(), String> {
        let n = cstr(name);
        let v = cstr(value);
        let mut p = v.as_ptr();
        let code = unsafe { (self.lib.set_property)(self.ptr, n.as_ptr(), ffi::FORMAT_STRING, &mut p as *mut _ as *mut c_void) };
        self.check(code, &format!("set {name}={value}"))
    }

    pub fn get_f64(&self, name: &str) -> Option<f64> {
        let n = cstr(name);
        let mut v = 0f64;
        let code = unsafe { (self.lib.get_property)(self.ptr, n.as_ptr(), ffi::FORMAT_DOUBLE, &mut v as *mut _ as *mut c_void) };
        (code >= 0).then_some(v)
    }

    pub fn get_i64(&self, name: &str) -> Option<i64> {
        let n = cstr(name);
        let mut v = 0i64;
        let code = unsafe { (self.lib.get_property)(self.ptr, n.as_ptr(), ffi::FORMAT_INT64, &mut v as *mut _ as *mut c_void) };
        (code >= 0).then_some(v)
    }

    pub fn get_string(&self, name: &str) -> Option<String> {
        let n = cstr(name);
        let mut p: *mut c_char = std::ptr::null_mut();
        let code = unsafe { (self.lib.get_property)(self.ptr, n.as_ptr(), ffi::FORMAT_STRING, &mut p as *mut _ as *mut c_void) };
        if code < 0 || p.is_null() {
            return None;
        }
        let s = unsafe { string_at(p) };
        unsafe { (self.lib.free)(p as *mut c_void) };
        Some(s)
    }

    pub fn observe(&self, id: u64, name: &str, format: Format) -> Result<(), String> {
        let n = cstr(name);
        self.check(unsafe { (self.lib.observe_property)(self.ptr, id, n.as_ptr(), format.raw()) }, &format!("observe {name}"))
    }

    pub fn request_log(&self, level: &str) -> Result<(), String> {
        let l = cstr(level);
        self.check(unsafe { (self.lib.request_log_messages)(self.ptr, l.as_ptr()) }, "log level")
    }

    /// Waits up to `timeout` seconds (negative: forever) for the next event.
    pub fn wait_event(&self, timeout: f64) -> Event {
        let ev = unsafe { (self.lib.wait_event)(self.ptr, timeout) };
        if ev.is_null() {
            return Event::None;
        }
        let ev = unsafe { &*ev };
        match ev.event_id {
            ffi::EVENT_NONE => Event::None,
            ffi::EVENT_SHUTDOWN => Event::Shutdown,
            ffi::EVENT_LOG_MESSAGE => {
                let m = unsafe { &*(ev.data as *const ffi::mpv_event_log_message) };
                unsafe { Event::Log { prefix: string_at(m.prefix), level: string_at(m.level), text: string_at(m.text) } }
            }
            ffi::EVENT_COMMAND_REPLY => Event::CommandReply {
                userdata: ev.reply_userdata,
                error: (ev.error < 0).then(|| self.lib.error(ev.error)),
            },
            ffi::EVENT_START_FILE => Event::StartFile,
            ffi::EVENT_END_FILE => {
                let e = unsafe { &*(ev.data as *const ffi::mpv_event_end_file) };
                Event::EndFile {
                    eof: e.reason == ffi::END_FILE_REASON_EOF,
                    error: (e.reason == ffi::END_FILE_REASON_ERROR).then(|| self.lib.error(e.error)),
                }
            }
            ffi::EVENT_FILE_LOADED => Event::FileLoaded,
            ffi::EVENT_VIDEO_RECONFIG => Event::VideoReconfig,
            ffi::EVENT_SEEK => Event::Seek,
            ffi::EVENT_PLAYBACK_RESTART => Event::PlaybackRestart,
            ffi::EVENT_PROPERTY_CHANGE => {
                let p = unsafe { &*(ev.data as *const ffi::mpv_event_property) };
                let value = unsafe {
                    match p.format {
                        ffi::FORMAT_FLAG if !p.data.is_null() => Value::Flag(*(p.data as *const c_int) != 0),
                        ffi::FORMAT_INT64 if !p.data.is_null() => Value::Int(*(p.data as *const i64)),
                        ffi::FORMAT_DOUBLE if !p.data.is_null() => Value::Double(*(p.data as *const f64)),
                        ffi::FORMAT_STRING if !p.data.is_null() => Value::Str(string_at(*(p.data as *const *const c_char))),
                        _ => Value::None,
                    }
                };
                Event::Property { id: ev.reply_userdata, name: unsafe { string_at(p.name) }, value }
            }
            other => Event::Other(other),
        }
    }

    /// Makes a blocked [`Handle::wait_event`] return.
    pub fn wakeup(&self) {
        unsafe { (self.lib.wakeup)(self.ptr) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { (self.lib.terminate_destroy)(self.ptr) }
    }
}

/// The software render context. Must be dropped before its [`Handle`] (it holds an `Arc`).
pub struct RenderContext {
    lib: &'static Lib,
    ptr: *mut ffi::mpv_render_context,
    _handle: Arc<Handle>,
    // Keeps the update callback's target alive while mpv may call it.
    _callback: Option<Box<Box<dyn Fn() + Send + Sync>>>,
}

// SAFETY: render functions may run on any one thread at a time (render.h, "Threading"); the
// context is moved to the render thread and used only there.
unsafe impl Send for RenderContext {}

unsafe extern "C" fn update_trampoline(data: *mut c_void) {
    let f = unsafe { &*(data as *const Box<dyn Fn() + Send + Sync>) };
    f();
}

impl RenderContext {
    /// A SW render context for `handle`; `on_update` runs on an mpv thread when a frame or a
    /// redraw is due, and must only wake the render thread.
    pub fn software(handle: Arc<Handle>, on_update: Box<dyn Fn() + Send + Sync>) -> Result<RenderContext, String> {
        let lib = handle.lib;
        let api = cstr("sw");
        let mut params = [
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_API_TYPE, data: api.as_ptr() as *mut c_void },
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        let mut ptr = std::ptr::null_mut();
        let code = unsafe { (lib.render_context_create)(&mut ptr, handle.ptr, params.as_mut_ptr()) };
        if code < 0 {
            return Err(format!("render context: {}", lib.error(code)));
        }
        let callback = Box::new(on_update);
        unsafe { (lib.render_context_set_update_callback)(ptr, Some(update_trampoline), &*callback as *const _ as *mut c_void) };
        Ok(RenderContext { lib, ptr, _handle: handle, _callback: Some(callback) })
    }

    /// `mpv_render_context_update`: true when a new frame should be rendered.
    pub fn update(&self) -> bool {
        unsafe { (self.lib.render_context_update)(self.ptr) & ffi::RENDER_UPDATE_FRAME != 0 }
    }

    /// Renders the current frame as `bgr0` into `buf` (`stride` bytes per row, `h` rows).
    ///
    /// # Safety contract (checked)
    /// `buf` must hold `stride * h` bytes and `stride >= w * 4`.
    pub fn render_bgr0(&self, w: u32, h: u32, stride: usize, buf: &mut [u8]) -> Result<(), String> {
        if w == 0 || h == 0 || stride < w as usize * 4 || buf.len() < stride * h as usize {
            return Err("bad render target".into());
        }
        let mut size = [w as c_int, h as c_int];
        let fmt = cstr("bgr0");
        let mut stride = stride;
        // Never sleep in here: mpv hands the frame over at its display time
        // (`video-timing-offset=0`), so the render thread only renders and pushes.
        let mut block: c_int = 0;
        let mut params = [
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut c_int as *mut c_void },
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_SW_FORMAT, data: fmt.as_ptr() as *mut c_void },
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_SW_STRIDE, data: &mut stride as *mut usize as *mut c_void },
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_SW_POINTER, data: buf.as_mut_ptr() as *mut c_void },
            ffi::mpv_render_param { type_: ffi::RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        let code = unsafe { (self.lib.render_context_render)(self.ptr, params.as_mut_ptr()) };
        if code < 0 { Err(format!("render: {}", self.lib.error(code))) } else { Ok(()) }
    }
}

impl Drop for RenderContext {
    fn drop(&mut self) {
        unsafe {
            (self.lib.render_context_set_update_callback)(self.ptr, None, std::ptr::null_mut());
            (self.lib.render_context_free)(self.ptr);
        }
    }
}
