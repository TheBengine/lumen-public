//! libmpv, loaded at run time. `libmpv-2.dll` is optional, like FFmpeg: without it Lumen plays
//! films in the webview. Only the calls Lumen uses are bound; names and values are client.h's.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value};
use windows::core::{HSTRING, PCSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};

pub const DLL: &str = "libmpv-2.dll";

pub const FORMAT_STRING: c_int = 1;
pub const FORMAT_FLAG: c_int = 3;
pub const FORMAT_INT64: c_int = 4;
pub const FORMAT_DOUBLE: c_int = 5;
pub const FORMAT_NODE: c_int = 6;
pub const FORMAT_NODE_ARRAY: c_int = 7;
pub const FORMAT_NODE_MAP: c_int = 8;

pub const EVENT_NONE: c_int = 0;
pub const EVENT_SHUTDOWN: c_int = 1;
pub const EVENT_LOG_MESSAGE: c_int = 2;
pub const EVENT_SET_PROPERTY_REPLY: c_int = 4;
pub const EVENT_COMMAND_REPLY: c_int = 5;
pub const EVENT_START_FILE: c_int = 6;
pub const EVENT_END_FILE: c_int = 7;
pub const EVENT_FILE_LOADED: c_int = 8;
pub const EVENT_CLIENT_MESSAGE: c_int = 16;
pub const EVENT_PLAYBACK_RESTART: c_int = 21;
pub const EVENT_PROPERTY_CHANGE: c_int = 22;
pub const EVENT_QUEUE_OVERFLOW: c_int = 24;

pub const END_FILE_ERROR: c_int = 4;

#[repr(C)]
pub struct Event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}
#[repr(C)]
pub struct EventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}
#[repr(C)]
pub struct EventLogMessage {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}
#[repr(C)]
pub struct EventStartFile {
    pub playlist_entry_id: i64,
}
#[repr(C)]
pub struct EventCommand {
    pub result: Node,
}
#[repr(C)]
pub struct EventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}
#[repr(C)]
pub struct EventClientMessage {
    pub num_args: c_int,
    pub args: *const *const c_char,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub union NodeValue {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double: f64,
    pub list: *mut NodeList,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Node {
    pub u: NodeValue,
    pub format: c_int,
}
#[repr(C)]
pub struct NodeList {
    pub num: c_int,
    pub values: *mut Node,
    pub keys: *mut *mut c_char,
}

type Handle = *mut c_void;

macro_rules! api {
    ($($field:ident = $name:literal : fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The bound functions. The library stays loaded until Lumen ends.
        pub struct Api { $($field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }
        impl Api {
            fn load(dll: &Path) -> Result<Api, String> {
                // SAFETY: a full path; dependencies come from its own folder or System32 only.
                let module = unsafe { LoadLibraryExW(&HSTRING::from(dll), None, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) }
                    .map_err(|e| format!("{}: {e}", dll.display()))?;
                Ok(Api { $($field: {
                    // SAFETY: the exported symbol has the signature client.h declares for it.
                    let f = unsafe { GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr())) }
                        .ok_or_else(|| format!("{} is missing in {}", $name, dll.display()))?;
                    unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(f) }
                },)* })
            }
        }
    };
}

api! {
    client_api_version = "mpv_client_api_version": fn() -> u32;
    error_string = "mpv_error_string": fn(c_int) -> *const c_char;
    create = "mpv_create": fn() -> Handle;
    initialize = "mpv_initialize": fn(Handle) -> c_int;
    terminate_destroy = "mpv_terminate_destroy": fn(Handle);
    set_option_string = "mpv_set_option_string": fn(Handle, *const c_char, *const c_char) -> c_int;
    command_ret = "mpv_command_ret": fn(Handle, *mut *const c_char, *mut Node) -> c_int;
    command_async = "mpv_command_async": fn(Handle, u64, *mut *const c_char) -> c_int;
    set_property_async = "mpv_set_property_async": fn(Handle, u64, *const c_char, c_int, *mut c_void) -> c_int;
    get_property = "mpv_get_property": fn(Handle, *const c_char, c_int, *mut c_void) -> c_int;
    observe_property = "mpv_observe_property": fn(Handle, u64, *const c_char, c_int) -> c_int;
    free_node_contents = "mpv_free_node_contents": fn(*mut Node);
    request_log_messages = "mpv_request_log_messages": fn(Handle, *const c_char) -> c_int;
    wait_event = "mpv_wait_event": fn(Handle, f64) -> *mut Event;
    wakeup = "mpv_wakeup": fn(Handle);
}

fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        out.push(dir.join(DLL));
    }
    out.extend(crate::addons::folder_of(&crate::addons::FILM_ENGINE).map(|d| d.join(DLL)));
    // Development builds take the copy scripts/fetch-mpv.ps1 put in the repository folder.
    #[cfg(debug_assertions)]
    out.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor").join("mpv").join(DLL));
    out
}

/// The library, once it is there: it can be installed while Lumen runs. `None` when it is missing
/// or can't be used (logged). Loaded once, it stays; whether to use it is [`installed`]'s answer.
pub fn api() -> Option<&'static Api> {
    static API: OnceLock<Api> = OnceLock::new();
    static LOADING: Mutex<()> = Mutex::new(());
    if let Some(api) = API.get() {
        return Some(api);
    }
    let _one = LOADING.lock().unwrap_or_else(|e| e.into_inner());
    if API.get().is_none() {
        let dll = candidates().into_iter().find(|p| p.is_file())?;
        match Api::load(&dll) {
            // SAFETY: takes nothing and only returns a number.
            Ok(api) => match unsafe { (api.client_api_version)() } >> 16 {
                2 => return Some(API.get_or_init(|| api)),
                major => eprintln!("lumen: {} has client API {major}, Lumen needs 2", dll.display()),
            },
            Err(e) => eprintln!("lumen: the film engine could not be loaded: {e}"),
        }
    }
    API.get()
}

/// The library is on this computer and works.
pub fn installed() -> bool {
    candidates().iter().any(|p| p.is_file()) && api().is_some()
}

/// "libmpv 2.5", or None when films play in the webview.
pub fn version() -> Option<String> {
    // SAFETY: takes nothing and only returns a number.
    let v = unsafe { (api().filter(|_| installed())?.client_api_version)() };
    Some(format!("libmpv {}.{}", v >> 16, v & 0xffff))
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// An mpv node as JSON (not-finite numbers and byte arrays become null).
///
/// # Safety
/// `node` must be a node mpv filled in.
pub unsafe fn node_value(node: &Node) -> Value {
    match node.format {
        FORMAT_STRING => Value::String(text(node.u.string)),
        FORMAT_FLAG => Value::Bool(node.u.flag != 0),
        FORMAT_INT64 => Value::from(node.u.int64),
        FORMAT_DOUBLE => Value::from(node.u.double),
        FORMAT_NODE_ARRAY | FORMAT_NODE_MAP => {
            let Some(list) = node.u.list.as_ref() else { return Value::Null };
            let n = usize::try_from(list.num).unwrap_or(0);
            if node.format == FORMAT_NODE_ARRAY {
                Value::Array((0..n).map(|i| node_value(&*list.values.add(i))).collect())
            } else {
                Value::Object((0..n).map(|i| (text(*list.keys.add(i)), node_value(&*list.values.add(i)))).collect::<Map<_, _>>())
            }
        }
        _ => Value::Null,
    }
}

/// What `wait` returned, copied out of mpv's own memory.
#[derive(Debug, Clone, PartialEq)]
pub enum Happened {
    Nothing,
    Shutdown,
    Log { prefix: String, level: String, text: String },
    /// An asynchronous command or property change that mpv refused.
    Refused(String),
    /// The answer to `load_later`: mpv's own number for the file.
    Entry { id: u64, entry: i64 },
    NotOpened { id: u64, error: String },
    StartFile(i64),
    /// The error text when the file could not be played.
    EndFile { entry: i64, error: Option<String> },
    Loaded,
    Restarted,
    Property { name: String, value: Value },
    Message(Vec<String>),
    Overflow,
}

/// One mpv player. mpv's client API may be called from any thread.
pub struct Mpv {
    api: &'static Api,
    handle: Handle,
}
// SAFETY: client.h: "The client API is generally fully thread-safe".
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

fn c(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| "a text for the film engine holds a zero byte".to_string())
}

/// `args` as the null-terminated array mpv takes, with the strings that keep it alive.
fn arg_array(args: &[&str]) -> Result<(Vec<CString>, Vec<*const c_char>), String> {
    let owned = args.iter().map(|a| c(a)).collect::<Result<Vec<_>, _>>()?;
    let mut ptrs: Vec<*const c_char> = owned.iter().map(|a| a.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    Ok((owned, ptrs))
}

impl Mpv {
    /// Creates and starts a player. An option this build of mpv doesn't know is logged and skipped.
    pub fn new(options: &[(&str, String)]) -> Result<Mpv, String> {
        let api = api().ok_or("the film engine isn't installed")?;
        // SAFETY: `create` takes nothing; the handle is checked before use and destroyed in `drop`.
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("the film engine could not be created".into());
        }
        let mpv = Mpv { api, handle };
        for (name, value) in options {
            let (n, v) = (c(name)?, c(value)?);
            // SAFETY: a live handle and two zero-terminated strings.
            if let Err(e) = mpv.check(unsafe { (api.set_option_string)(handle, n.as_ptr(), v.as_ptr()) }) {
                eprintln!("lumen: film engine option {name}={value}: {e}");
            }
        }
        // SAFETY: a live handle, initialized once.
        mpv.check(unsafe { (api.initialize)(handle) })?;
        let level = c("warn")?;
        // SAFETY: as above.
        mpv.check(unsafe { (api.request_log_messages)(handle, level.as_ptr()) })?;
        Ok(mpv)
    }

    fn check(&self, code: c_int) -> Result<(), String> {
        if code >= 0 {
            return Ok(());
        }
        // SAFETY: returns a static string for every code.
        Err(unsafe { text((self.api.error_string)(code)) })
    }

    pub fn observe(&self, name: &str) -> Result<(), String> {
        let n = c(name)?;
        // SAFETY: a live handle and a zero-terminated name.
        self.check(unsafe { (self.api.observe_property)(self.handle, 0, n.as_ptr(), FORMAT_NODE) })
    }

    /// Runs a command and waits for it. Not from the main thread: mpv may be busy with a slow disk.
    pub fn command(&self, args: &[&str]) -> Result<Value, String> {
        let (_owned, mut ptrs) = arg_array(args)?;
        let mut result = Node { u: NodeValue { int64: 0 }, format: 0 };
        // SAFETY: a null-terminated array of strings that outlive the call; mpv fills `result`.
        unsafe {
            self.check((self.api.command_ret)(self.handle, ptrs.as_mut_ptr(), &mut result))?;
            let value = node_value(&result);
            (self.api.free_node_contents)(&mut result);
            Ok(value)
        }
    }

    /// Queues opening a file in place of the current one. The answer, `Happened::Entry` or
    /// `Happened::NotOpened` with this `id` (not 0), comes before the file's own events. Never as a
    /// direct `command`: mpv lets those pass the queue, and the "stop" waiting there for the file
    /// before would end this one.
    /// `options` are the file's own ("" for none).
    pub fn load_later(&self, id: u64, path: &str, options: &str) -> Result<(), String> {
        let args = ["loadfile", path, "replace", "-1", options];
        let (_owned, mut ptrs) = arg_array(if options.is_empty() { &args[..3] } else { &args })?;
        // SAFETY: as in `command`; mpv copies the arguments.
        self.check(unsafe { (self.api.command_async)(self.handle, id, ptrs.as_mut_ptr()) })
    }

    /// Queues a command; mpv carries queued calls out in order. A refusal comes as an event.
    pub fn command_later(&self, args: &[&str]) -> Result<(), String> {
        let (_owned, mut ptrs) = arg_array(args)?;
        // SAFETY: as in `command`; mpv copies the arguments.
        self.check(unsafe { (self.api.command_async)(self.handle, 0, ptrs.as_mut_ptr()) })
    }

    /// Queues a property change (see `command_later`).
    pub fn set_later(&self, name: &str, value: &str) -> Result<(), String> {
        let (n, v) = (c(name)?, c(value)?);
        let mut data = v.as_ptr();
        // SAFETY: for FORMAT_STRING the data is a pointer to the string pointer; mpv copies it.
        self.check(unsafe { (self.api.set_property_async)(self.handle, 0, n.as_ptr(), FORMAT_STRING, (&mut data as *mut *const c_char).cast()) })
    }

    pub fn get(&self, name: &str) -> Result<Value, String> {
        let n = c(name)?;
        let mut node = Node { u: NodeValue { int64: 0 }, format: 0 };
        // SAFETY: mpv fills the node on success only; its contents are freed after copying.
        unsafe {
            self.check((self.api.get_property)(self.handle, n.as_ptr(), FORMAT_NODE, (&mut node as *mut Node).cast()))?;
            let value = node_value(&node);
            (self.api.free_node_contents)(&mut node);
            Ok(value)
        }
    }

    /// Ends a `wait` in progress.
    pub fn wake(&self) {
        // SAFETY: a live handle.
        unsafe { (self.api.wakeup)(self.handle) }
    }

    /// The next event, waiting at most `seconds`. Only one thread may call this.
    pub fn wait(&self, seconds: f64) -> Happened {
        // SAFETY: the event and what it points to stay valid until the next call; all of it is copied here.
        unsafe {
            let e = &*(self.api.wait_event)(self.handle, seconds);
            match e.event_id {
                EVENT_NONE => Happened::Nothing,
                EVENT_SHUTDOWN => Happened::Shutdown,
                EVENT_LOG_MESSAGE => {
                    let m = &*e.data.cast::<EventLogMessage>();
                    Happened::Log { prefix: text(m.prefix), level: text(m.level), text: text(m.text).trim_end().to_string() }
                }
                EVENT_COMMAND_REPLY if e.reply_userdata != 0 => {
                    let id = e.reply_userdata;
                    if e.error < 0 {
                        Happened::NotOpened { id, error: text((self.api.error_string)(e.error)) }
                    } else {
                        match node_value(&(*e.data.cast::<EventCommand>()).result).get("playlist_entry_id").and_then(Value::as_i64) {
                            Some(entry) => Happened::Entry { id, entry },
                            None => Happened::NotOpened { id, error: "no playlist entry".into() },
                        }
                    }
                }
                EVENT_SET_PROPERTY_REPLY | EVENT_COMMAND_REPLY if e.error < 0 => Happened::Refused(text((self.api.error_string)(e.error))),
                EVENT_START_FILE => Happened::StartFile((*e.data.cast::<EventStartFile>()).playlist_entry_id),
                EVENT_END_FILE => {
                    let end = &*e.data.cast::<EventEndFile>();
                    let error = (end.reason == END_FILE_ERROR).then(|| text((self.api.error_string)(end.error)));
                    Happened::EndFile { entry: end.playlist_entry_id, error }
                }
                EVENT_FILE_LOADED => Happened::Loaded,
                EVENT_PLAYBACK_RESTART => Happened::Restarted,
                EVENT_PROPERTY_CHANGE => {
                    let p = &*e.data.cast::<EventProperty>();
                    let value = if p.format == FORMAT_NODE && !p.data.is_null() { node_value(&*p.data.cast::<Node>()) } else { Value::Null };
                    Happened::Property { name: text(p.name), value }
                }
                EVENT_CLIENT_MESSAGE => {
                    let m = &*e.data.cast::<EventClientMessage>();
                    Happened::Message((0..usize::try_from(m.num_args).unwrap_or(0)).map(|i| text(*m.args.add(i))).collect())
                }
                EVENT_QUEUE_OVERFLOW => Happened::Overflow,
                _ => Happened::Nothing,
            }
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        // SAFETY: the last owner; nobody uses the handle after this. Blocks until the picture's
        // window is gone, which needs the main thread to answer: never dropped there.
        unsafe { (self.api.terminate_destroy)(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_become_json() {
        let mut title = c("Dansk").unwrap().into_bytes_with_nul();
        let mut keys = [c("lang").unwrap(), c("id").unwrap(), c("on").unwrap(), c("fps").unwrap()].map(CString::into_raw);
        let mut values = [
            Node { u: NodeValue { string: title.as_mut_ptr().cast() }, format: FORMAT_STRING },
            Node { u: NodeValue { int64: 2 }, format: FORMAT_INT64 },
            Node { u: NodeValue { flag: 1 }, format: FORMAT_FLAG },
            Node { u: NodeValue { double: f64::NAN }, format: FORMAT_DOUBLE },
        ];
        let mut map = NodeList { num: 4, values: values.as_mut_ptr(), keys: keys.as_mut_ptr() };
        let mut item = Node { u: NodeValue { list: &mut map }, format: FORMAT_NODE_MAP };
        let mut list = NodeList { num: 1, values: &mut item, keys: std::ptr::null_mut() };
        let node = Node { u: NodeValue { list: &mut list }, format: FORMAT_NODE_ARRAY };
        let v = unsafe { node_value(&node) };
        assert_eq!(v, serde_json::json!([{ "lang": "Dansk", "id": 2, "on": true, "fps": null }]));
        for k in keys {
            drop(unsafe { CString::from_raw(k) });
        }
    }

    /// Runs only where the library is (scripts/fetch-mpv.ps1): it starts, answers and ends.
    #[test]
    fn the_engine_starts_and_answers() {
        if api().is_none() {
            eprintln!("skipped: no {DLL}");
            return;
        }
        let mpv = Mpv::new(&[("vo", "null".into()), ("ao", "null".into()), ("idle", "yes".into())]).unwrap();
        mpv.set_later("speed", "2.5").unwrap();
        mpv.command(&["set", "volume", "40"]).unwrap();
        // A later one is not in order with the calls that wait.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while mpv.get("speed").unwrap().as_f64() != Some(2.5) {
            assert!(std::time::Instant::now() < end, "the speed was never set");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(mpv.get("volume").unwrap().as_f64(), Some(40.0));
        assert!(mpv.command(&["no-such-command"]).is_err());
        assert!(mpv.get("no-such-property").is_err());
        assert!(mpv.command(&["set", "volume", "a\0b"]).is_err());
    }

    /// Flipping quickly through films: the "stop" for the one left must not end the next one.
    #[test]
    fn a_file_opened_right_after_a_stop_is_loaded() {
        if api().is_none() {
            eprintln!("skipped: no {DLL}");
            return;
        }
        let mpv = Mpv::new(&[("vo", "null".into()), ("ao", "null".into()), ("idle", "yes".into())]).unwrap();
        for id in 1..=60u64 {
            mpv.command_later(&["stop"]).unwrap();
            mpv.load_later(id, "av://lavfi:color=black:s=64x64:d=60", "").unwrap();
            let (mut mine, mut current) = (None, 0);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < end, "film {id} never loaded");
                match mpv.wait(0.5) {
                    Happened::Entry { id: i, entry } if i == id => mine = Some(entry),
                    Happened::StartFile(entry) => current = entry,
                    Happened::Loaded if Some(current) == mine => break,
                    _ => {}
                }
            }
        }
    }
}
