//! PS5-style native video player powered by libmpv (libmpv-2.dll).
//!
//! Architecture on Windows:
//! - Video renders hardware-accelerated (D3D11 GPU + hwdec=auto-safe) inside a
//!   dedicated borderless Win32 host HWND (`PS5MpvHost`) sized to the launcher.
//! - Directly above that video HWND sits a transparent WebView2 window
//!   (`media-osd` -> `/ui/media_osd.html`) drawing the PS5 timeline, audio/sub
//!   track pickers, seek indicators, and handling controller/keyboard/mouse.

use crate::util::{now_ms, send, send_to};
use crate::{games, launcher, winapi};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewWindow, WebviewWindowBuilder};
use windows::core::{HSTRING, PCSTR, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, LoadCursorW, RegisterClassW,
    SetWindowPos, ShowWindow, HWND_TOP, IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WNDCLASSW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

const OSD_LABEL: &str = "media-osd";
const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "avi", "mov", "webm", "ts", "m2ts", "mts", "flv", "wmv", "m4v", "mpg", "mpeg",
    "vob", "ogm", "rmvb", "3gp", "divx",
];

// ---- Exact ABI from include/mpv/client.h ----
#[repr(C)]
struct MpvHandle {
    _private: [u8; 0],
}

const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;

const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
const MPV_EVENT_SEEK: c_int = 20;
const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

struct MpvApi {
    _module: isize,
    mpv_create: unsafe extern "C" fn() -> *mut MpvHandle,
    mpv_initialize: unsafe extern "C" fn(*mut MpvHandle) -> c_int,
    mpv_terminate_destroy: unsafe extern "C" fn(*mut MpvHandle),
    mpv_set_option_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int,
    mpv_set_property: unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int,
    mpv_set_property_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int,
    mpv_get_property: unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int,
    mpv_get_property_string: unsafe extern "C" fn(*mut MpvHandle, *const c_char) -> *mut c_char,
    mpv_free: unsafe extern "C" fn(*mut c_void),
    mpv_command: unsafe extern "C" fn(*mut MpvHandle, *const *const c_char) -> c_int,
    mpv_observe_property: unsafe extern "C" fn(*mut MpvHandle, u64, *const c_char, c_int) -> c_int,
    mpv_wait_event: unsafe extern "C" fn(*mut MpvHandle, f64) -> *mut MpvEvent,
    mpv_error_string: unsafe extern "C" fn(c_int) -> *const c_char,
}

unsafe impl Send for MpvApi {}
unsafe impl Sync for MpvApi {}

static MPV_API: Mutex<Option<&'static (MpvApi, String)>> = Mutex::new(None);

pub fn find_dll(app: Option<&AppHandle>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("libmpv-2.dll"));
            candidates.push(dir.join("deps").join("libmpv-2.dll"));
        }
    }
    if let Some(a) = app {
        let data = &launcher(a).dirs.data;
        candidates.push(data.join("libmpv-2.dll"));
        candidates.push(data.join("mpv").join("libmpv-2.dll"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("libmpv-2.dll"));
        candidates.push(cwd.join("src-tauri").join("libmpv-2.dll"));
    }
    for p in candidates {
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

unsafe fn load_sym<T>(module: HMODULE, name: &[u8]) -> Result<T, String> {
    let ptr = GetProcAddress(module, PCSTR(name.as_ptr()))
        .ok_or_else(|| format!("Missing symbol {}", String::from_utf8_lossy(name)))?;
    Ok(std::mem::transmute_copy(&ptr))
}

fn load_mpv(app: Option<&AppHandle>) -> Result<&'static (MpvApi, String), String> {
    let mut slot = MPV_API.lock().unwrap();
    if let Some(cached) = *slot {
        return Ok(cached);
    }
    unsafe {
        let path = find_dll(app);
        let load_str = path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "libmpv-2.dll".to_string());
        let w = HSTRING::from(&load_str);
        let module = LoadLibraryW(&w).map_err(|e| {
            format!(
                "Không nạp được libmpv-2.dll ({load_str}): {e}. Đặt libmpv-2.dll cạnh file .exe."
            )
        })?;
        let api = MpvApi {
            _module: module.0 as isize,
            mpv_create: load_sym(module, b"mpv_create\0")?,
            mpv_initialize: load_sym(module, b"mpv_initialize\0")?,
            mpv_terminate_destroy: load_sym(module, b"mpv_terminate_destroy\0")?,
            mpv_set_option_string: load_sym(module, b"mpv_set_option_string\0")?,
            mpv_set_property: load_sym(module, b"mpv_set_property\0")?,
            mpv_set_property_string: load_sym(module, b"mpv_set_property_string\0")?,
            mpv_get_property: load_sym(module, b"mpv_get_property\0")?,
            mpv_get_property_string: load_sym(module, b"mpv_get_property_string\0")?,
            mpv_free: load_sym(module, b"mpv_free\0")?,
            mpv_command: load_sym(module, b"mpv_command\0")?,
            mpv_observe_property: load_sym(module, b"mpv_observe_property\0")?,
            mpv_wait_event: load_sym(module, b"mpv_wait_event\0")?,
            mpv_error_string: load_sym(module, b"mpv_error_string\0")?,
        };
        let leaked: &'static (MpvApi, String) = Box::leak(Box::new((api, load_str)));
        *slot = Some(leaked);
        Ok(leaked)
    }
}

struct MpvHandleBox {
    ptr: *mut MpvHandle,
    destroy: unsafe extern "C" fn(*mut MpvHandle),
}
unsafe impl Send for MpvHandleBox {}
unsafe impl Sync for MpvHandleBox {}
impl Drop for MpvHandleBox {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.destroy)(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

#[derive(Default)]
pub struct MediaPlayerState {
    active: AtomicBool,
    osd_ready: AtomicBool,
    session_gen: AtomicU64,
    video_hwnd: AtomicIsize,
    ctx: Mutex<Option<Arc<MpvHandleBox>>>,
    snapshot: Mutex<PlayerSnapshot>,
    playlist: Mutex<(Vec<String>, usize)>,
    open_lock: tokio::sync::Mutex<()>,
}

#[derive(Clone, Default)]
struct PlayerSnapshot {
    active: bool,
    path: String,
    title: String,
    pos: f64,
    duration: f64,
    paused: bool,
    eof: bool,
    buffering: bool,
    volume: f64,
    muted: bool,
    speed: f64,
    aspect: String,
    hwdec: String,
    vcodec: String,
    acodec: String,
    width: i64,
    height: i64,
    fps: f64,
    tracks: Value,
    chapters: Value,
    playlist_count: usize,
    playlist_index: usize,
    error: String,
}

impl PlayerSnapshot {
    fn to_json(&self) -> Value {
        json!({
            "active": self.active,
            "path": self.path,
            "title": self.title,
            "pos": self.pos,
            "duration": self.duration,
            "paused": self.paused,
            "eof": self.eof,
            "buffering": self.buffering,
            "volume": self.volume,
            "muted": self.muted,
            "speed": self.speed,
            "aspect": self.aspect,
            "hwdec": self.hwdec,
            "vcodec": self.vcodec,
            "acodec": self.acodec,
            "width": self.width,
            "height": self.height,
            "fps": self.fps,
            "tracks": self.tracks,
            "chapters": self.chapters,
            "playlistCount": self.playlist_count,
            "playlistIndex": self.playlist_index,
            "error": self.error,
        })
    }
}

pub fn available(app: &AppHandle) -> Value {
    match find_dll(Some(app)) {
        Some(p) => json!({ "installed": true, "path": p.to_string_lossy() }),
        None => match load_mpv(Some(app)) {
            Ok((_, p)) => json!({ "installed": true, "path": p }),
            Err(e) => json!({ "installed": false, "error": e }),
        },
    }
}

pub fn is_active(app: &AppHandle) -> bool {
    launcher(app).mediaplayer.active.load(Ordering::SeqCst)
}

#[allow(dead_code)]
pub fn osd_visible(app: &AppHandle) -> bool {
    is_active(app)
        && app
            .get_webview_window(OSD_LABEL)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false)
}

// ---- Win32 Video Host Window ----
unsafe extern "system" fn video_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

static VIDEO_CLASS_REG: OnceLock<()> = OnceLock::new();

fn ensure_video_hwnd(owner_hwnd: isize) -> isize {
    let cls_name = HSTRING::from("PS5MediaVideoHost");
    VIDEO_CLASS_REG.get_or_init(|| unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(video_wnd_proc),
            hInstance: HINSTANCE::default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(CreateSolidBrush(COLORREF(0x00000000)).0),
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
    let mut r = RECT::default();
    unsafe {
        if owner_hwnd != 0 {
            let _ = GetWindowRect(HWND(owner_hwnd as *mut c_void), &mut r);
        }
    }
    let w = (r.right - r.left).max(1280);
    let h = (r.bottom - r.top).max(720);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(HSTRING::from("PS5 Media Video").as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            r.left,
            r.top,
            w,
            h,
            Some(HWND(owner_hwnd as *mut c_void)),
            None,
            None,
            None,
        )
    };
    hwnd.map(|x| x.0 as isize).unwrap_or(0)
}

// ---- Transparent OSD WebView Window ----
fn create_osd(app: &AppHandle) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window(OSD_LABEL) {
        return Some(w);
    }
    let state = &launcher(app).mediaplayer;
    state.osd_ready.store(false, Ordering::SeqCst);
    let app_loaded = app.clone();
    let builder = WebviewWindowBuilder::new(app, OSD_LABEL, crate::blank_url())
        .title("PS5 Media Player OSD")
        .visible(false)
        .focused(false)
        .transparent(true)
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .on_navigation(|u| crate::stay_in_app(u) && u.path() == "/ui/media_osd.html")
        .on_page_load(move |_w, p| {
            if matches!(p.event(), tauri::webview::PageLoadEvent::Finished)
                && p.url().path() == "/ui/media_osd.html"
            {
                let a = app_loaded.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    launcher(&a)
                        .mediaplayer
                        .osd_ready
                        .store(true, Ordering::SeqCst);
                });
            }
        });
    let win = match crate::browser_args(builder).build() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("[mediaplayer] osd window build failed: {e}");
            return None;
        }
    };
    crate::webview2::tune(&win, false);
    crate::protocol::map_folders_and_load(app, &win, "media_osd.html");
    Some(win)
}

async fn ensure_osd_ready(app: &AppHandle) -> Option<WebviewWindow> {
    let win = app.get_webview_window(OSD_LABEL).or_else(|| {
        let a = app.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = app.run_on_main_thread(move || {
            let _ = tx.send(create_osd(&a));
        });
        rx.recv().ok().flatten()
    })?;
    for _ in 0..120 {
        if launcher(app).mediaplayer.osd_ready.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Some(win)
}

pub fn sync_rect(app: &AppHandle) {
    let mp = &launcher(app).mediaplayer;
    if !mp.active.load(Ordering::SeqCst) {
        return;
    }
    let a = app.clone();
    let _ = app.run_on_main_thread(move || unsafe {
        let Some(main_win) = a.get_window("main") else { return };
        let main_hwnd = games::window_hwnd(&main_win);
        let mut r = RECT::default();
        if GetWindowRect(HWND(main_hwnd as *mut c_void), &mut r).is_err() {
            return;
        }
        let x = r.left;
        let y = r.top;
        let w = (r.right - r.left).max(640);
        let h = (r.bottom - r.top).max(360);
        let v_hwnd = launcher(&a).mediaplayer.video_hwnd.load(Ordering::SeqCst);
        let o_hwnd = a
            .get_webview_window(OSD_LABEL)
            .map(|win| games::hwnd_of(&win))
            .unwrap_or(0);
        if o_hwnd != 0 {
            let _ = SetWindowPos(
                HWND(o_hwnd as *mut c_void),
                Some(HWND_TOP),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        if v_hwnd != 0 {
            let after = if o_hwnd != 0 {
                Some(HWND(o_hwnd as *mut c_void))
            } else {
                None
            };
            let _ = SetWindowPos(
                HWND(v_hwnd as *mut c_void),
                after,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    });
}

// ---- MPV Helpers ----
fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_else(|_| CString::new("").unwrap())
}

fn mpv_err(api: &MpvApi, code: c_int) -> String {
    if code >= 0 {
        return String::new();
    }
    unsafe {
        let p = (api.mpv_error_string)(code);
        if p.is_null() {
            format!("mpv error {code}")
        } else {
            CStr::from_ptr(p).to_string_lossy().to_string()
        }
    }
}

fn mpv_get_str(api: &MpvApi, ctx: *mut MpvHandle, name: &str) -> Option<String> {
    let cname = cstr(name);
    unsafe {
        let p = (api.mpv_get_property_string)(ctx, cname.as_ptr());
        if p.is_null() {
            return None;
        }
        let s = CStr::from_ptr(p).to_string_lossy().to_string();
        (api.mpv_free)(p as *mut c_void);
        Some(s)
    }
}

fn mpv_get_f64(api: &MpvApi, ctx: *mut MpvHandle, name: &str) -> Option<f64> {
    let cname = cstr(name);
    let mut val = 0.0_f64;
    let rc = unsafe {
        (api.mpv_get_property)(
            ctx,
            cname.as_ptr(),
            MPV_FORMAT_DOUBLE,
            &mut val as *mut f64 as *mut c_void,
        )
    };
    if rc >= 0 { Some(val) } else { None }
}

fn mpv_get_i64(api: &MpvApi, ctx: *mut MpvHandle, name: &str) -> Option<i64> {
    let cname = cstr(name);
    let mut val = 0_i64;
    let rc = unsafe {
        (api.mpv_get_property)(
            ctx,
            cname.as_ptr(),
            MPV_FORMAT_INT64,
            &mut val as *mut i64 as *mut c_void,
        )
    };
    if rc >= 0 { Some(val) } else { None }
}

fn mpv_get_flag(api: &MpvApi, ctx: *mut MpvHandle, name: &str) -> Option<bool> {
    let cname = cstr(name);
    let mut val: c_int = 0;
    let rc = unsafe {
        (api.mpv_get_property)(
            ctx,
            cname.as_ptr(),
            MPV_FORMAT_FLAG,
            &mut val as *mut c_int as *mut c_void,
        )
    };
    if rc >= 0 { Some(val != 0) } else { None }
}

fn mpv_cmd(api: &MpvApi, ctx: *mut MpvHandle, args: &[&str]) -> Result<(), String> {
    let cstrings: Vec<CString> = args.iter().map(|s| cstr(s)).collect();
    let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    let rc = unsafe { (api.mpv_command)(ctx, ptrs.as_ptr()) };
    if rc < 0 {
        Err(mpv_err(api, rc))
    } else {
        Ok(())
    }
}

fn mpv_set_str(api: &MpvApi, ctx: *mut MpvHandle, name: &str, val: &str) -> Result<(), String> {
    let cn = cstr(name);
    let cv = cstr(val);
    let rc = unsafe { (api.mpv_set_property_string)(ctx, cn.as_ptr(), cv.as_ptr()) };
    if rc < 0 {
        Err(mpv_err(api, rc))
    } else {
        Ok(())
    }
}

fn mpv_set_f64(api: &MpvApi, ctx: *mut MpvHandle, name: &str, mut val: f64) -> Result<(), String> {
    let cn = cstr(name);
    let rc = unsafe {
        (api.mpv_set_property)(
            ctx,
            cn.as_ptr(),
            MPV_FORMAT_DOUBLE,
            &mut val as *mut f64 as *mut c_void,
        )
    };
    if rc < 0 {
        Err(mpv_err(api, rc))
    } else {
        Ok(())
    }
}

fn mpv_set_i64(api: &MpvApi, ctx: *mut MpvHandle, name: &str, mut val: i64) -> Result<(), String> {
    let cn = cstr(name);
    let rc = unsafe {
        (api.mpv_set_property)(
            ctx,
            cn.as_ptr(),
            MPV_FORMAT_INT64,
            &mut val as *mut i64 as *mut c_void,
        )
    };
    if rc < 0 {
        Err(mpv_err(api, rc))
    } else {
        Ok(())
    }
}

fn mpv_set_flag(api: &MpvApi, ctx: *mut MpvHandle, name: &str, val: bool) -> Result<(), String> {
    let cn = cstr(name);
    let mut v: c_int = if val { 1 } else { 0 };
    let rc = unsafe {
        (api.mpv_set_property)(
            ctx,
            cn.as_ptr(),
            MPV_FORMAT_FLAG,
            &mut v as *mut c_int as *mut c_void,
        )
    };
    if rc < 0 {
        Err(mpv_err(api, rc))
    } else {
        Ok(())
    }
}

fn refresh_media_meta(api: &MpvApi, ctx: *mut MpvHandle, snap: &mut PlayerSnapshot) {
    if let Some(t) = mpv_get_str(api, ctx, "media-title") {
        if !t.is_empty() {
            snap.title = t;
        }
    }
    if let Some(s) = mpv_get_str(api, ctx, "track-list") {
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            snap.tracks = v;
        }
    }
    if let Some(s) = mpv_get_str(api, ctx, "chapter-list") {
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            snap.chapters = v;
        }
    }
    snap.hwdec = mpv_get_str(api, ctx, "hwdec-current").unwrap_or_default();
    snap.vcodec = mpv_get_str(api, ctx, "video-codec").unwrap_or_default();
    snap.acodec = mpv_get_str(api, ctx, "audio-codec-name").unwrap_or_default();
    snap.width = mpv_get_i64(api, ctx, "video-params/w").unwrap_or(0);
    snap.height = mpv_get_i64(api, ctx, "video-params/h").unwrap_or(0);
    snap.fps = mpv_get_f64(api, ctx, "container-fps").unwrap_or(0.0);
    if let Some(d) = mpv_get_f64(api, ctx, "duration") {
        snap.duration = d;
    }
    if let Some(p) = mpv_get_f64(api, ctx, "time-pos") {
        snap.pos = p;
    }
    if let Some(v) = mpv_get_f64(api, ctx, "volume") {
        snap.volume = v;
    }
    if let Some(m) = mpv_get_flag(api, ctx, "mute") {
        snap.muted = m;
    }
    if let Some(sp) = mpv_get_f64(api, ctx, "speed") {
        snap.speed = sp;
    }
}

fn emit_state(app: &AppHandle, snap: &PlayerSnapshot) {
    let payload = snap.to_json();
    send_to(app, OSD_LABEL, "mpv:state", payload.clone());
    send_to(app, "main", "mpv:state", payload);
}

// ---- Resume History ----
fn history_file(app: &AppHandle) -> PathBuf {
    launcher(app).dirs.data.join("mpv_history.json")
}

pub fn load_history(app: &AppHandle) -> Vec<Value> {
    let p = history_file(app);
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

pub fn save_history_entry(app: &AppHandle, path: &str, pos: f64, duration: f64) {
    if path.is_empty() {
        return;
    }
    let mut items = load_history(app);
    items.retain(|it| {
        it["path"]
            .as_str()
            .is_some_and(|p| !p.eq_ignore_ascii_case(path))
    });
    let name = Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());
    // Clear resume point if practically finished (>96% or within last 12s).
    let resume = if duration > 30.0 && (pos < 3.0 || duration - pos < 12.0 || pos / duration > 0.96)
    {
        0.0
    } else {
        pos
    };
    items.insert(
        0,
        json!({
            "path": path,
            "name": name,
            "pos": resume,
            "duration": duration,
            "updatedAt": now_ms(),
        }),
    );
    items.truncate(60);
    let _ = crate::util::atomic_write(
        &history_file(app),
        serde_json::to_string_pretty(&Value::Array(items))
            .unwrap_or_default()
            .as_bytes(),
    );
}

pub fn clear_history(app: &AppHandle, path: Option<&str>) -> Value {
    let items = if let Some(target) = path {
        let mut cur = load_history(app);
        cur.retain(|it| {
            it["path"]
                .as_str()
                .is_some_and(|p| !p.eq_ignore_ascii_case(target))
        });
        cur
    } else {
        Vec::new()
    };
    let _ = crate::util::atomic_write(
        &history_file(app),
        serde_json::to_string_pretty(&Value::Array(items.clone()))
            .unwrap_or_default()
            .as_bytes(),
    );
    Value::Array(items)
}

// ---- Directory / Video File Scanner ----
pub fn list_dir(app: &AppHandle, dir: Option<&str>) -> Result<Value, String> {
    let target = match dir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => dirs_default_videos(app),
    };
    if !target.exists() {
        return Err(format!("Không tìm thấy thư mục: {}", target.display()));
    }
    let history = load_history(app);
    let mut dirs = Vec::new();
    let mut videos = Vec::new();
    let rd = std::fs::read_dir(&target).map_err(|e| format!("Không đọc được thư mục: {e}"))?;
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('$') || name.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            dirs.push(json!({
                "name": name,
                "path": path.to_string_lossy(),
                "isDir": true,
            }));
        } else if meta.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            if VIDEO_EXTS.contains(&ext.as_str()) {
                let pstr = path.to_string_lossy().to_string();
                let hist = history
                    .iter()
                    .find(|it| it["path"].as_str().is_some_and(|hp| hp.eq_ignore_ascii_case(&pstr)));
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                videos.push(json!({
                    "name": name,
                    "path": pstr,
                    "ext": ext.to_uppercase(),
                    "size": meta.len(),
                    "modified": modified,
                    "pos": hist.and_then(|h| h["pos"].as_f64()).unwrap_or(0.0),
                    "duration": hist.and_then(|h| h["duration"].as_f64()).unwrap_or(0.0),
                }));
            }
        }
    }
    dirs.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    videos.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    let parent = target.parent().map(|p| p.to_string_lossy().to_string());
    Ok(json!({
        "dir": target.to_string_lossy(),
        "parent": parent,
        "dirs": dirs,
        "videos": videos,
    }))
}

fn dirs_default_videos(app: &AppHandle) -> PathBuf {
    if let Some(p) = load_history(app)
        .first()
        .and_then(|h| h["path"].as_str())
        .and_then(|p| Path::new(p).parent())
        .filter(|p| p.is_dir())
    {
        return p.to_path_buf();
    }
    let user = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"));
    let vids = user.join("Videos");
    if vids.is_dir() { vids } else { user }
}

// ---- Media Folders Recursive Scanner ----
fn media_library_file(app: &AppHandle) -> PathBuf {
    launcher(app).dirs.data.join("mpv_library.json")
}

fn configured_media_folders(app: &AppHandle) -> Vec<String> {
    let val = crate::setting(app, "mediaFolders");
    val.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn save_media_folders(app: &AppHandle, folders: &[String]) {
    let l = launcher(app);
    {
        let mut s = l.settings.lock().unwrap();
        s.data["mediaFolders"] = json!(folders);
        let _ = s.save();
    }
    send(app, "settings:changed", json!({ "mediaFolders": folders }));
}

pub fn scan_media(app: &AppHandle) -> Value {
    let folders = configured_media_folders(app);
    let mut seen: HashSet<String> = HashSet::new();
    let mut found: Vec<Value> = Vec::new();

    for root_str in &folders {
        let root = PathBuf::from(root_str);
        if !root.is_dir() {
            continue;
        }
        let mut stack: Vec<(PathBuf, usize)> = vec![(root, 0)];
        while let Some((dir, depth)) = stack.pop() {
            if depth > 12 {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let p = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('$') || name.starts_with('.') {
                    continue;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    let lower = name.to_ascii_lowercase();
                    if lower == "system volume information" || lower == "node_modules" {
                        continue;
                    }
                    stack.push((p, depth + 1));
                } else if ft.is_file() {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !VIDEO_EXTS.contains(&ext.as_str()) {
                        continue;
                    }
                    let pstr = p.to_string_lossy().to_string();
                    let key = pstr.to_ascii_lowercase();
                    if !seen.insert(key) {
                        continue;
                    }
                    let Ok(meta) = entry.metadata() else {
                        continue;
                    };
                    let folder_name = p
                        .parent()
                        .and_then(|par| par.file_name())
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| root_str.clone());
                    let modified = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    found.push(json!({
                        "name": name,
                        "path": pstr,
                        "dir": p.parent().map(|par| par.to_string_lossy().to_string()).unwrap_or_default(),
                        "folderName": folder_name,
                        "ext": ext.to_uppercase(),
                        "size": meta.len(),
                        "modified": modified,
                    }));
                }
            }
        }
    }

    found.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });

    let _ = crate::util::atomic_write(
        &media_library_file(app),
        serde_json::to_string_pretty(&json!({
            "folders": folders,
            "videos": found,
            "scannedAt": now_ms(),
        }))
        .unwrap_or_default()
        .as_bytes(),
    );

    let enriched = attach_history(app, &found);
    let out = json!({
        "folders": folders,
        "count": enriched.len(),
        "videos": enriched,
    });
    send(app, "mpv:library", out.clone());
    out
}

fn attach_history(app: &AppHandle, videos: &[Value]) -> Vec<Value> {
    let history = load_history(app);
    let mut by_path: HashMap<String, (Value, Value)> = HashMap::with_capacity(history.len());
    for it in &history {
        if let Some(hp) = it["path"].as_str() {
            by_path.insert(hp.to_lowercase(), (it["pos"].clone(), it["duration"].clone()));
        }
    }
    videos
        .iter()
        .map(|v| {
            let mut item = v.clone();
            let key = item["path"].as_str().unwrap_or("").to_lowercase();
            if let Some((pos, dur)) = by_path.get(&key) {
                item["pos"] = pos.clone();
                item["duration"] = dur.clone();
            } else {
                item["pos"] = json!(0.0);
                item["duration"] = json!(0.0);
            }
            item
        })
        .collect()
}

pub fn media_library(app: &AppHandle) -> Value {
    let folders = configured_media_folders(app);
    let p = media_library_file(app);
    if !p.is_file() && !folders.is_empty() {
        return scan_media(app);
    }
    let raw = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({ "videos": [] }));
    let list = raw["videos"].as_array().cloned().unwrap_or_default();
    let enriched = attach_history(app, &list);
    json!({
        "folders": folders,
        "count": enriched.len(),
        "videos": enriched,
    })
}

pub fn add_media_folder(app: &AppHandle, folder: &str) -> Result<Value, String> {
    let trimmed = folder.trim();
    if trimmed.is_empty() || !Path::new(trimmed).is_dir() {
        return Err("Thư mục không tồn tại".into());
    }
    let mut folders = configured_media_folders(app);
    if !folders.iter().any(|f| f.eq_ignore_ascii_case(trimmed)) {
        folders.push(trimmed.to_string());
        save_media_folders(app, &folders);
    }
    Ok(scan_media(app))
}

pub fn remove_media_folder(app: &AppHandle, folder: &str) -> Value {
    let trimmed = folder.trim();
    let mut folders = configured_media_folders(app);
    folders.retain(|f| !f.eq_ignore_ascii_case(trimmed));
    save_media_folders(app, &folders);
    scan_media(app)
}

// ---- Playback Open / Event Loop / Close ----
fn teardown_mpv_sync(app: &AppHandle) {
    let mp = &launcher(app).mediaplayer;
    let prev_path;
    let prev_pos;
    let prev_dur;
    {
        let mut s = mp.snapshot.lock().unwrap();
        prev_path = s.path.clone();
        prev_pos = s.pos;
        prev_dur = s.duration;
        s.active = false;
    }
    if !prev_path.is_empty() {
        save_history_entry(app, &prev_path, prev_pos, prev_dur);
    }
    mp.session_gen.fetch_add(1, Ordering::SeqCst);
    mp.active.store(false, Ordering::SeqCst);
    let old_ctx = mp.ctx.lock().unwrap().take();
    if let (Some(ctx_box), Ok((api, _))) = (&old_ctx, load_mpv(Some(app))) {
        let _ = mpv_cmd(api, ctx_box.ptr, &["quit"]);
    }
    drop(old_ctx);
    let old_hwnd = mp.video_hwnd.swap(0, Ordering::SeqCst);
    let a = app.clone();
    let _ = app.run_on_main_thread(move || unsafe {
        if let Some(osd) = a.get_webview_window(OSD_LABEL) {
            let _ = osd.hide();
        }
        if old_hwnd != 0 {
            let _ = ShowWindow(HWND(old_hwnd as *mut c_void), SW_HIDE);
            let _ = DestroyWindow(HWND(old_hwnd as *mut c_void));
        }
    });
}

pub async fn open(
    app: &AppHandle,
    path: String,
    start_sec: Option<f64>,
    playlist: Option<Vec<String>>,
) -> Result<Value, String> {
    let target = Path::new(&path);
    if !target.is_file() {
        return Err(format!("Không tìm thấy tệp video: {path}"));
    }
    let (api, _) = load_mpv(Some(app))?;

    // Build / refresh playlist (provided list OR sibling video files in the same folder).
    let plist = match playlist {
        Some(list) if !list.is_empty() => list,
        _ => sibling_videos(target),
    };
    let pidx = plist
        .iter()
        .position(|p| p.eq_ignore_ascii_case(&path))
        .unwrap_or(0);

    let l = launcher(app);
    let _open_guard = l.mediaplayer.open_lock.lock().await;
    // Tear down any previous session cleanly before spawning new video HWND.
    if is_active(app) {
        let a_td = app.clone();
        let _ = tokio::task::spawn_blocking(move || teardown_mpv_sync(&a_td)).await;
    }

    let Some(osd_win) = ensure_osd_ready(app).await else {
        return Err("Không khởi tạo được lớp điều khiển Media OSD".into());
    };

    // Create Win32 video HWND on the main UI thread so D3D11/GPU swapchain messages pump cleanly.
    let a_win = app.clone();
    let (tx_hwnd, rx_hwnd) = std::sync::mpsc::channel::<isize>();
    let _ = app.run_on_main_thread(move || {
        let owner = a_win
            .get_window("main")
            .map(|w| games::window_hwnd(&w))
            .unwrap_or(0);
        let hwnd = ensure_video_hwnd(owner);
        let _ = tx_hwnd.send(hwnd);
    });
    let video_hwnd = rx_hwnd
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "Hết thời gian tạo cửa sổ video".to_string())?;
    if video_hwnd == 0 {
        return Err("Không tạo được cửa sổ dựng hình video".into());
    }

    let mp = &launcher(app).mediaplayer;
    let gen = mp.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
    mp.video_hwnd.store(video_hwnd, Ordering::SeqCst);
    *mp.playlist.lock().unwrap() = (plist.clone(), pidx);

    let ctx = unsafe { (api.mpv_create)() };
    if ctx.is_null() {
        let a_fail = app.clone();
        let _ = tokio::task::spawn_blocking(move || teardown_mpv_sync(&a_fail)).await;
        return Err("mpv_create thất bại".into());
    }

    let init_res: Result<(), String> = (|| {
        let set_opt = |k: &str, v: &str| -> Result<(), String> {
            let ck = cstr(k);
            let cv = cstr(v);
            let rc = unsafe { (api.mpv_set_option_string)(ctx, ck.as_ptr(), cv.as_ptr()) };
            if rc < 0 {
                Err(format!("{k}={v}: {}", mpv_err(api, rc)))
            } else {
                Ok(())
            }
        };
        set_opt("wid", &video_hwnd.to_string())?;
        set_opt("vo", "gpu")?;
        set_opt("gpu-api", "d3d11")?;
        set_opt("hwdec", "auto-safe")?;
        set_opt("keep-open", "yes")?;
        set_opt("keepaspect", "yes")?;
        set_opt("osc", "no")?;
        set_opt("osd-level", "0")?;
        set_opt("input-default-bindings", "no")?;
        set_opt("input-vo-keyboard", "no")?;
        set_opt("input-cursor", "no")?;
        set_opt("cursor-autohide", "no")?;
        set_opt("sub-auto", "fuzzy")?;
        set_opt("sub-font", "Segoe UI")?;
        set_opt("sub-font-size", "46")?;
        set_opt("slang", "vi,vie,en,eng")?;
        set_opt("hr-seek", "yes")?;
        set_opt("demuxer-max-bytes", "134217728")?;
        if let Some(st) = start_sec {
            if st > 2.0 {
                set_opt("start", &format!("{st:.2}"))?;
            }
        }
        let rc = unsafe { (api.mpv_initialize)(ctx) };
        if rc < 0 {
            // Fallback to safe software/direct3d if gpu-api=d3d11 failed on an unusual GPU
            let _ = set_opt("gpu-api", "auto");
            let rc2 = unsafe { (api.mpv_initialize)(ctx) };
            if rc2 < 0 {
                return Err(format!("mpv_initialize thất bại: {}", mpv_err(api, rc2)));
            }
        }
        for (prop, fmt) in [
            ("time-pos", MPV_FORMAT_DOUBLE),
            ("duration", MPV_FORMAT_DOUBLE),
            ("pause", MPV_FORMAT_FLAG),
            ("paused-for-cache", MPV_FORMAT_FLAG),
            ("eof-reached", MPV_FORMAT_FLAG),
            ("volume", MPV_FORMAT_DOUBLE),
            ("mute", MPV_FORMAT_FLAG),
            ("speed", MPV_FORMAT_DOUBLE),
            ("track-list", MPV_FORMAT_STRING),
        ] {
            let cp = cstr(prop);
            unsafe { (api.mpv_observe_property)(ctx, 0, cp.as_ptr(), fmt) };
        }
        Ok(())
    })();

    if let Err(e) = init_res {
        unsafe { (api.mpv_terminate_destroy)(ctx) };
        let a_fail = app.clone();
        let _ = app.run_on_main_thread(move || unsafe {
            let _ = DestroyWindow(HWND(video_hwnd as *mut c_void));
            if let Some(m) = a_fail.get_window("main") {
                let _ = m.set_focus();
            }
        });
        mp.video_hwnd.store(0, Ordering::SeqCst);
        return Err(e);
    }

    let ctx_box = Arc::new(MpvHandleBox { ptr: ctx, destroy: api.mpv_terminate_destroy });
    *mp.ctx.lock().unwrap() = Some(ctx_box.clone());
    mp.active.store(true, Ordering::SeqCst);

    let title = target
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.clone());
    {
        let mut snap = mp.snapshot.lock().unwrap();
        *snap = PlayerSnapshot {
            active: true,
            path: path.clone(),
            title,
            pos: start_sec.unwrap_or(0.0),
            duration: 0.0,
            paused: false,
            eof: false,
            buffering: true,
            volume: 100.0,
            muted: false,
            speed: 1.0,
            aspect: "auto".into(),
            tracks: json!([]),
            chapters: json!([]),
            playlist_count: plist.len(),
            playlist_index: pidx,
            ..Default::default()
        };
    }

    if let Err(e) = mpv_cmd(api, ctx_box.ptr, &["loadfile", &path, "replace"]) {
        teardown_mpv_sync(app);
        return Err(format!("Không mở được video: {e}"));
    }

    // Position and reveal video HWND + transparent OSD above it cleanly, enable helper pad forwarding, and move focus to OSD.
    sync_rect(app);
    let o_hwnd = games::hwnd_of(&osd_win);
    let app_f = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = app_f.get_webview_window(OSD_LABEL) {
            winapi::restore_and_show(games::hwnd_of(&w));
            let _ = w.set_focus();
        }
    });
    let app_f2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let sys = launcher(&app_f2).system.clone();
        sys.set_pad_forward(true).await;
        let _ = sys.focus_window(o_hwnd).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        if is_active(&app_f2) {
            let app_f3 = app_f2.clone();
            let _ = app_f2.run_on_main_thread(move || {
                if let Some(w) = app_f3.get_webview_window(OSD_LABEL) {
                    let _ = w.set_focus();
                    crate::webview2::focus_page(&w);
                }
            });
        }
    });

    // Event pump thread: observes mpv events & emits throttled snapshots to OSD.
    let app_ev = app.clone();
    std::thread::spawn(move || {
        let mut last_emit = std::time::Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        let mut dirty = true;
        let mut need_meta = false;

        loop {
            let mp = &launcher(&app_ev).mediaplayer;
            if mp.session_gen.load(Ordering::SeqCst) != gen || !mp.active.load(Ordering::SeqCst) {
                break;
            }
            let ev_ptr = unsafe { (api.mpv_wait_event)(ctx_box.ptr, 0.08) };
            if ev_ptr.is_null() {
                continue;
            }
            let ev = unsafe { &*ev_ptr };
            match ev.event_id {
                MPV_EVENT_SHUTDOWN => {
                    break;
                }
                MPV_EVENT_FILE_LOADED | MPV_EVENT_VIDEO_RECONFIG | MPV_EVENT_PLAYBACK_RESTART => {
                    need_meta = true;
                    dirty = true;
                    let mut snap = mp.snapshot.lock().unwrap();
                    snap.buffering = false;
                }
                MPV_EVENT_SEEK => {
                    dirty = true;
                }
                MPV_EVENT_END_FILE => {
                    if ev.error < 0 {
                        let msg = mpv_err(api, ev.error);
                        let mut snap = mp.snapshot.lock().unwrap();
                        snap.error = msg;
                        snap.buffering = false;
                        dirty = true;
                    }
                }
                MPV_EVENT_PROPERTY_CHANGE => {
                    if !ev.data.is_null() {
                        let prop = unsafe { &*(ev.data as *const MpvEventProperty) };
                        if !prop.name.is_null() {
                            let name = unsafe { CStr::from_ptr(prop.name) }.to_string_lossy();
                            let mut snap = mp.snapshot.lock().unwrap();
                            match name.as_ref() {
                                "time-pos" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                    snap.pos = unsafe { *(prop.data as *const f64) };
                                    snap.buffering = false;
                                    dirty = true;
                                }
                                "duration" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                    snap.duration = unsafe { *(prop.data as *const f64) };
                                    dirty = true;
                                }
                                "pause" if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                    snap.paused = unsafe { *(prop.data as *const c_int) } != 0;
                                    emit_state(&app_ev, &snap);
                                    dirty = false;
                                }
                                "paused-for-cache" if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                    snap.buffering = unsafe { *(prop.data as *const c_int) } != 0;
                                    dirty = true;
                                }
                                "eof-reached" if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                    let reached = unsafe { *(prop.data as *const c_int) } != 0;
                                    snap.eof = reached;
                                    if reached {
                                        emit_state(&app_ev, &snap);
                                        dirty = false;
                                    }
                                }
                                "volume" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                    snap.volume = unsafe { *(prop.data as *const f64) };
                                    dirty = true;
                                }
                                "mute" if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                                    snap.muted = unsafe { *(prop.data as *const c_int) } != 0;
                                    dirty = true;
                                }
                                "speed" if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                                    snap.speed = unsafe { *(prop.data as *const f64) };
                                    dirty = true;
                                }
                                "track-list" => {
                                    need_meta = true;
                                    dirty = true;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                MPV_EVENT_NONE | _ => {}
            }

            if need_meta {
                need_meta = false;
                let mut snap = mp.snapshot.lock().unwrap();
                refresh_media_meta(api, ctx_box.ptr, &mut snap);
                emit_state(&app_ev, &snap);
                last_emit = std::time::Instant::now();
                dirty = false;
            } else if dirty && last_emit.elapsed() >= Duration::from_millis(180) {
                let snap = mp.snapshot.lock().unwrap().clone();
                emit_state(&app_ev, &snap);
                last_emit = std::time::Instant::now();
                dirty = false;
            }
        }
    });

    let out = mp.snapshot.lock().unwrap().to_json();
    Ok(out)
}

fn sibling_videos(target: &Path) -> Vec<String> {
    let Some(dir) = target.parent() else {
        return vec![target.to_string_lossy().to_string()];
    };
    let mut out = Vec::new();
    let seen: HashSet<String> = HashSet::new();
    let _ = seen;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                let ext = p
                    .extension()
                    .and_then(|x| x.to_str())
                    .map(|x| x.to_ascii_lowercase())
                    .unwrap_or_default();
                if VIDEO_EXTS.contains(&ext.as_str()) {
                    out.push(p.to_string_lossy().to_string());
                }
            }
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    if out.is_empty() {
        out.push(target.to_string_lossy().to_string());
    }
    out
}

pub async fn close(app: &AppHandle) -> Value {
    let l = launcher(app);
    let _open_guard = l.mediaplayer.open_lock.lock().await;
    let a = app.clone();
    let _ = tokio::task::spawn_blocking(move || teardown_mpv_sync(&a)).await;
    if !crate::overlay::visible(app) {
        launcher(app).system.set_pad_forward(false).await;
    }
    let a_focus = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(m) = a_focus.get_window("main") {
            winapi::restore_and_show(games::window_hwnd(&m));
            let _ = m.set_focus();
        }
        if let Some(mw) = a_focus.get_webview("main") {
            crate::webview2::focus_webview(&mw);
        }
    });
    if let Some(m) = app.get_window("main") {
        let _ = launcher(app).system.focus_window(games::window_hwnd(&m)).await;
        let a2 = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(mw) = a2.get_webview("main") {
                crate::webview2::focus_webview(&mw);
            }
        });
    }
    send(app, "mpv:closed", json!({}));
    json!({ "ok": true })
}

pub async fn command(app: &AppHandle, action: &str, arg: Option<Value>) -> Result<Value, String> {
    let (api, _) = load_mpv(Some(app))?;
    let mp = &launcher(app).mediaplayer;

    if action == "getState" {
        return Ok(mp.snapshot.lock().unwrap().to_json());
    }
    if action == "next" || action == "prev" {
        let (list, idx) = mp.playlist.lock().unwrap().clone();
        if list.len() <= 1 {
            return Ok(mp.snapshot.lock().unwrap().to_json());
        }
        let next_idx = if action == "next" {
            (idx + 1) % list.len()
        } else {
            (idx + list.len() - 1) % list.len()
        };
        let next_path = list[next_idx].clone();
        return open(app, next_path, Some(0.0), Some(list)).await;
    }

    let Some(ctx_box) = mp.ctx.lock().unwrap().clone() else {
        return Err("Chưa có video nào đang phát".into());
    };
    let ctx = ctx_box.ptr;
    let arg = arg.unwrap_or(Value::Null);

    match action {
        "togglePause" => {
            let cur = mpv_get_flag(api, ctx, "pause").unwrap_or(false);
            mpv_set_flag(api, ctx, "pause", !cur)?;
        }
        "pause" => mpv_set_flag(api, ctx, "pause", true)?,
        "play" => mpv_set_flag(api, ctx, "pause", false)?,
        "seekRel" => {
            let delta = arg.as_f64().unwrap_or(0.0);
            mpv_cmd(api, ctx, &["seek", &format!("{delta:.3}"), "relative"])?;
        }
        "seekAbs" => {
            let pos = arg.as_f64().unwrap_or(0.0).max(0.0);
            mpv_cmd(api, ctx, &["seek", &format!("{pos:.3}"), "absolute"])?;
        }
        "setAudio" => {
            if let Some(id) = arg.as_i64() {
                mpv_set_i64(api, ctx, "aid", id)?;
            } else if let Some(s) = arg.as_str() {
                mpv_set_str(api, ctx, "aid", s)?;
            }
        }
        "setSub" => {
            if let Some(id) = arg.as_i64() {
                mpv_set_i64(api, ctx, "sid", id)?;
            } else if let Some(s) = arg.as_str() {
                mpv_set_str(api, ctx, "sid", s)?;
            }
        }
        "addSubFile" => {
            if let Some(p) = arg.as_str() {
                mpv_cmd(api, ctx, &["sub-add", p, "select"])?;
            }
        }
        "subDelay" => {
            let delta = arg.as_f64().unwrap_or(0.0);
            let cur = mpv_get_f64(api, ctx, "sub-delay").unwrap_or(0.0);
            mpv_set_f64(api, ctx, "sub-delay", cur + delta)?;
        }
        "setVolume" => {
            let v = arg.as_f64().unwrap_or(100.0).clamp(0.0, 130.0);
            mpv_set_f64(api, ctx, "volume", v)?;
        }
        "toggleMute" => {
            let cur = mpv_get_flag(api, ctx, "mute").unwrap_or(false);
            mpv_set_flag(api, ctx, "mute", !cur)?;
        }
        "setSpeed" => {
            let sp = arg.as_f64().unwrap_or(1.0).clamp(0.25, 4.0);
            mpv_set_f64(api, ctx, "speed", sp)?;
        }
        "setAspect" => {
            let mode = arg.as_str().unwrap_or("auto");
            match mode {
                "16:9" => {
                    let _ = mpv_set_f64(api, ctx, "panscan", 0.0);
                    mpv_set_str(api, ctx, "video-aspect-override", "16:9")?;
                }
                "4:3" => {
                    let _ = mpv_set_f64(api, ctx, "panscan", 0.0);
                    mpv_set_str(api, ctx, "video-aspect-override", "4:3")?;
                }
                "21:9" => {
                    let _ = mpv_set_f64(api, ctx, "panscan", 0.0);
                    mpv_set_str(api, ctx, "video-aspect-override", "21:9")?;
                }
                "fill" => {
                    let _ = mpv_set_str(api, ctx, "video-aspect-override", "-1");
                    mpv_set_f64(api, ctx, "panscan", 1.0)?;
                }
                _ => {
                    let _ = mpv_set_f64(api, ctx, "panscan", 0.0);
                    mpv_set_str(api, ctx, "video-aspect-override", "-1")?;
                }
            }
            mp.snapshot.lock().unwrap().aspect = mode.to_string();
        }
        "setHwdec" => {
            let mode = arg.as_str().unwrap_or("auto-safe");
            mpv_set_str(api, ctx, "hwdec", mode)?;
        }
        _ => return Err(format!("Lệnh mpv không hợp lệ: {action}")),
    }

    let mut snap = mp.snapshot.lock().unwrap();
    refresh_media_meta(api, ctx, &mut snap);
    let j = snap.to_json();
    emit_state(app, &snap);
    Ok(j)
}
