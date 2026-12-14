//! The ~20 libmpv symbols the preview needs, loaded with `dlopen` (libloading) so a missing
//! libmpv shows a message instead of failing to start. Types follow `mpv/client.h` and
//! `mpv/render.h` (client API 2.x, mpv ≥ 0.35).

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_double, c_int, c_ulong, c_void};
use std::sync::OnceLock;

pub enum mpv_handle {}
pub enum mpv_render_context {}

pub const FORMAT_NONE: c_int = 0;
pub const FORMAT_STRING: c_int = 1;
pub const FORMAT_FLAG: c_int = 3;
pub const FORMAT_INT64: c_int = 4;
pub const FORMAT_DOUBLE: c_int = 5;

pub const EVENT_NONE: c_int = 0;
pub const EVENT_SHUTDOWN: c_int = 1;
pub const EVENT_LOG_MESSAGE: c_int = 2;
pub const EVENT_COMMAND_REPLY: c_int = 5;
pub const EVENT_START_FILE: c_int = 6;
pub const EVENT_END_FILE: c_int = 7;
pub const EVENT_FILE_LOADED: c_int = 8;
pub const EVENT_VIDEO_RECONFIG: c_int = 17;
pub const EVENT_SEEK: c_int = 20;
pub const EVENT_PLAYBACK_RESTART: c_int = 21;
pub const EVENT_PROPERTY_CHANGE: c_int = 22;

pub const END_FILE_REASON_EOF: c_int = 0;
pub const END_FILE_REASON_ERROR: c_int = 4;

pub const RENDER_PARAM_INVALID: c_int = 0;
pub const RENDER_PARAM_API_TYPE: c_int = 1;
pub const RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
pub const RENDER_PARAM_SW_SIZE: c_int = 17;
pub const RENDER_PARAM_SW_FORMAT: c_int = 18;
pub const RENDER_PARAM_SW_STRIDE: c_int = 19;
pub const RENDER_PARAM_SW_POINTER: c_int = 20;
pub const RENDER_UPDATE_FRAME: u64 = 1;

#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[repr(C)]
pub struct mpv_event_log_message {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

#[repr(C)]
pub struct mpv_render_param {
    pub type_: c_int,
    pub data: *mut c_void,
}

pub type UpdateFn = unsafe extern "C" fn(*mut c_void);

/// The loaded library and its functions. Lives for the whole process once loaded.
pub struct Lib {
    _lib: libloading::Library,
    pub client_api_version: unsafe extern "C" fn() -> c_ulong,
    pub error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    pub free: unsafe extern "C" fn(*mut c_void),
    pub create: unsafe extern "C" fn() -> *mut mpv_handle,
    pub initialize: unsafe extern "C" fn(*mut mpv_handle) -> c_int,
    pub terminate_destroy: unsafe extern "C" fn(*mut mpv_handle),
    pub set_option_string: unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int,
    pub command: unsafe extern "C" fn(*mut mpv_handle, *const *const c_char) -> c_int,
    pub command_async: unsafe extern "C" fn(*mut mpv_handle, u64, *const *const c_char) -> c_int,
    pub set_property: unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    pub set_property_async: unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int, *mut c_void) -> c_int,
    pub get_property: unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    pub observe_property: unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int,
    pub request_log_messages: unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> c_int,
    pub wait_event: unsafe extern "C" fn(*mut mpv_handle, c_double) -> *mut mpv_event,
    pub wakeup: unsafe extern "C" fn(*mut mpv_handle),
    pub render_context_create: unsafe extern "C" fn(*mut *mut mpv_render_context, *mut mpv_handle, *mut mpv_render_param) -> c_int,
    pub render_context_set_update_callback: unsafe extern "C" fn(*mut mpv_render_context, Option<UpdateFn>, *mut c_void),
    pub render_context_update: unsafe extern "C" fn(*mut mpv_render_context) -> u64,
    pub render_context_render: unsafe extern "C" fn(*mut mpv_render_context, *mut mpv_render_param) -> c_int,
    pub render_context_free: unsafe extern "C" fn(*mut mpv_render_context),
}

/// File names tried in order. `HASAMI_LIBMPV` (a path) wins, for bundles and tests.
fn candidates() -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("HASAMI_LIBMPV")
        && !p.is_empty()
    {
        v.push(p);
    }
    if cfg!(target_os = "macos") {
        // A copy bundled in Hasami.app (Contents/Frameworks), then the loader's own search
        // (DYLD_LIBRARY_PATH, DYLD_FALLBACK_LIBRARY_PATH), then Homebrew (Apple silicon,
        // Intel) and MacPorts: an app opened from the Finder has none of them in its paths.
        if let Some(frameworks) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.join("Frameworks/libmpv.2.dylib"))) {
            v.push(frameworks.to_string_lossy().into_owned());
        }
        v.extend(
            ["libmpv.2.dylib", "libmpv.dylib", "/opt/homebrew/lib/libmpv.2.dylib", "/usr/local/lib/libmpv.2.dylib", "/opt/local/lib/libmpv.2.dylib"].map(String::from),
        );
    } else if cfg!(windows) {
        v.extend(["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"].map(String::from));
    } else {
        // A copy bundled beside the binary (the AppImage's usr/lib/hasami/lib), then the
        // system's.
        if let Some(lib) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("lib/libmpv.so.2"))).filter(|p| p.is_file()) {
            v.push(lib.to_string_lossy().into_owned());
        }
        v.extend(["libmpv.so.2", "libmpv.so"].map(String::from));
    }
    v
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        // SAFETY: the type on the left is the C signature from mpv's headers.
        *unsafe { $lib.get(concat!($name, "\0").as_bytes()) }.map_err(|e| format!("{}: {e}", $name))?
    };
}

impl Lib {
    fn open() -> Result<Lib, String> {
        let mut errors = Vec::new();
        for name in candidates() {
            // SAFETY: loading libmpv runs its (well-behaved) initialisers only.
            match unsafe { libloading::Library::new(&name) } {
                Ok(lib) => return Self::bind(lib),
                Err(e) => errors.push(format!("{name}: {e}")),
            }
        }
        Err(format!("libmpv not found ({})", errors.join("; ")))
    }

    fn bind(lib: libloading::Library) -> Result<Lib, String> {
        let l = Lib {
            client_api_version: sym!(lib, "mpv_client_api_version"),
            error_string: sym!(lib, "mpv_error_string"),
            free: sym!(lib, "mpv_free"),
            create: sym!(lib, "mpv_create"),
            initialize: sym!(lib, "mpv_initialize"),
            terminate_destroy: sym!(lib, "mpv_terminate_destroy"),
            set_option_string: sym!(lib, "mpv_set_option_string"),
            command: sym!(lib, "mpv_command"),
            command_async: sym!(lib, "mpv_command_async"),
            set_property: sym!(lib, "mpv_set_property"),
            set_property_async: sym!(lib, "mpv_set_property_async"),
            get_property: sym!(lib, "mpv_get_property"),
            observe_property: sym!(lib, "mpv_observe_property"),
            request_log_messages: sym!(lib, "mpv_request_log_messages"),
            wait_event: sym!(lib, "mpv_wait_event"),
            wakeup: sym!(lib, "mpv_wakeup"),
            render_context_create: sym!(lib, "mpv_render_context_create"),
            render_context_set_update_callback: sym!(lib, "mpv_render_context_set_update_callback"),
            render_context_update: sym!(lib, "mpv_render_context_update"),
            render_context_render: sym!(lib, "mpv_render_context_render"),
            render_context_free: sym!(lib, "mpv_render_context_free"),
            _lib: lib,
        };
        // Client API 2.x (mpv 0.35+) has the SW render API we rely on.
        let v = unsafe { (l.client_api_version)() };
        if (v >> 16) < 2 {
            return Err(format!("libmpv too old (client API {}.{}, need 2.0)", v >> 16, v & 0xffff));
        }
        Ok(l)
    }

    pub fn error(&self, code: c_int) -> String {
        // SAFETY: mpv returns a static string for every code.
        let p = unsafe { (self.error_string)(code) };
        if p.is_null() { format!("mpv error {code}") } else { unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned() }
    }
}

static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();

/// libmpv, loaded once. The error says which names were tried.
pub fn lib() -> Result<&'static Lib, String> {
    LIB.get_or_init(Lib::open).as_ref().map_err(Clone::clone)
}
