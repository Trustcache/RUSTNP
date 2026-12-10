//! iOS platform helpers. Bridges to Swift/UIKit/WebKit/AVFoundation/UserNotifications
//! via a narrow C ABI (`npgo_ios_*`).

use std::ffi::{CStr, CString, c_char};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use crate::scan::ScanOptions;
use crate::{Insets, PlannedReminder, SSO_CALLBACK_PACKAGE, SSO_PACKAGE, SsoCallback, StoredWebSession, WebSession};

unsafe extern "C" {
    fn npgo_ios_log(level: i32, tag: *const c_char, msg: *const c_char);
    fn npgo_ios_data_dir() -> *mut c_char;
    fn npgo_ios_cache_dir() -> *mut c_char;
    fn npgo_ios_free_string(ptr: *mut c_char);
    fn npgo_ios_app_version_code() -> u64;
    fn npgo_ios_window_insets(
        left: *mut i32,
        top: *mut i32,
        right: *mut i32,
        bottom: *mut i32,
    );
    fn npgo_ios_ime_inset() -> i32;
    fn npgo_ios_system_dark_mode() -> i32;
    fn npgo_ios_set_system_bars_dark(dark: bool);
    fn npgo_ios_system_animations_enabled() -> bool;
    fn npgo_ios_copy_to_clipboard(text: *const c_char) -> bool;
    fn npgo_ios_open_url(url: *const c_char) -> bool;
    fn npgo_ios_pick_splash_gif() -> bool;
    fn npgo_ios_reset_splash_gif() -> bool;
    fn npgo_ios_pick_mc_file(ticket: i64) -> bool;
    fn npgo_ios_save_mc_file(
        ticket: i64,
        name: *const c_char,
        mime: *const c_char,
        bytes: *const u8,
        len: usize,
    ) -> bool;
    fn npgo_ios_open_sso(
        url: *const c_char,
        auto_login: bool,
        silent: bool,
        clear_npgo: bool,
    ) -> bool;
    fn npgo_ios_start_background_refresh(url: *const c_char);
    fn npgo_ios_cancel_background_refresh();
    fn npgo_ios_stored_npgo_cookies() -> *mut c_char;
    fn npgo_ios_clear_npgo_session_cookies() -> bool;
    fn npgo_ios_restore_npgo_session_cookies(header: *const c_char) -> bool;
    fn npgo_ios_export_identity_cookies() -> *mut c_char;
    fn npgo_ios_restore_identity_cookies(snapshot: *const c_char) -> bool;
    fn npgo_ios_sync_ipl_reminders(payload_json: *const c_char) -> bool;
    fn npgo_ios_clear_ipl_reminders() -> bool;
    fn npgo_ios_request_notification_permission() -> bool;
    fn npgo_ios_start_scan(enhanced: bool, speedup_cam: bool) -> bool;
}

static INITIALISED: AtomicBool = AtomicBool::new(false);
static CALLBACK: Mutex<Option<SsoCallback>> = Mutex::new(None);
static WEB_SESSION: Mutex<Option<WebSession>> = Mutex::new(None);
static SSO_CANCELLED: Mutex<bool> = Mutex::new(false);
static RESUMED: AtomicBool = AtomicBool::new(false);
static SPLASH_GIF_CHANGED: AtomicBool = AtomicBool::new(false);
static MC_TICKET: AtomicI64 = AtomicI64::new(1);
static MC_PICK: Mutex<Option<(i64, super::McPick)>> = Mutex::new(None);
static MC_SAVE_TICKET: AtomicI64 = AtomicI64::new(1);
static MC_SAVE: Mutex<Option<(i64, super::McSaveResult)>> = Mutex::new(None);
static SCAN_CLOSED: Mutex<Option<Option<String>>> = Mutex::new(None);

pub fn init() {
    INITIALISED.store(true, Ordering::Release);
}

pub fn log_message(level: i32, tag: &str, message: &str) {
    let Ok(tag_c) = CString::new(tag) else {
        return;
    };
    let Ok(msg_c) = CString::new(message.replace('\0', " ")) else {
        return;
    };
    unsafe {
        npgo_ios_log(level, tag_c.as_ptr(), msg_c.as_ptr());
    }
}

fn take_owned_c_string(ptr: *mut c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    unsafe { npgo_ios_free_string(ptr) };
    Some(text)
}

pub fn data_dir() -> Option<PathBuf> {
    take_owned_c_string(unsafe { npgo_ios_data_dir() })
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn cache_dir() -> Option<PathBuf> {
    take_owned_c_string(unsafe { npgo_ios_cache_dir() })
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn app_version_code() -> u64 {
    unsafe { npgo_ios_app_version_code() }
}

pub fn window_insets() -> Insets {
    let mut left = 0;
    let mut top = 0;
    let mut right = 0;
    let mut bottom = 0;
    unsafe {
        npgo_ios_window_insets(&mut left, &mut top, &mut right, &mut bottom);
    }
    Insets {
        left,
        top,
        right,
        bottom,
    }
}

pub fn ime_inset() -> i32 {
    unsafe { npgo_ios_ime_inset() }
}

pub fn system_dark_mode() -> Option<bool> {
    match unsafe { npgo_ios_system_dark_mode() } {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

pub fn set_system_bars_dark(dark: bool) -> Result<(), String> {
    unsafe { npgo_ios_set_system_bars_dark(dark) };
    Ok(())
}

pub fn system_animations_enabled() -> bool {
    unsafe { npgo_ios_system_animations_enabled() }
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let c_text = CString::new(text).map_err(|_| "clipboard text contains NUL".to_owned())?;
    if unsafe { npgo_ios_copy_to_clipboard(c_text.as_ptr()) } {
        Ok(())
    } else {
        Err("iOS pasteboard unavailable".to_owned())
    }
}

pub fn open_url(url: &str) -> Result<(), String> {
    let c_url = CString::new(url).map_err(|_| "invalid URL".to_owned())?;
    if unsafe { npgo_ios_open_url(c_url.as_ptr()) } {
        Ok(())
    } else {
        Err("Could not open URL in Safari".to_owned())
    }
}

pub fn pick_splash_gif() -> Result<(), String> {
    if unsafe { npgo_ios_pick_splash_gif() } {
        Ok(())
    } else {
        Err("Could not open the iOS file picker.".to_owned())
    }
}

pub fn reset_splash_gif() -> Result<(), String> {
    if unsafe { npgo_ios_reset_splash_gif() } {
        Ok(())
    } else {
        Err("Could not reset custom splash.".to_owned())
    }
}

pub fn pick_mc_file() -> Result<i64, &'static str> {
    const ERROR: &str = "Could not open the iOS document picker.";
    let ticket = MC_TICKET.fetch_add(1, Ordering::Relaxed);
    if unsafe { npgo_ios_pick_mc_file(ticket) } {
        Ok(ticket)
    } else {
        Err(ERROR)
    }
}

pub fn take_mc_pick() -> Option<(i64, super::McPick)> {
    MC_PICK.lock().ok()?.take()
}

pub fn save_mc_file(name: &str, mime: &str, bytes: &[u8]) -> Result<i64, String> {
    const ERROR: &str = "Could not open the iOS share/save sheet.";
    let ticket = MC_SAVE_TICKET.fetch_add(1, Ordering::Relaxed);
    let c_name = CString::new(name).unwrap_or_else(|_| CString::new("medical-certificate").unwrap());
    let c_mime =
        CString::new(mime).unwrap_or_else(|_| CString::new("application/octet-stream").unwrap());
    let ok = unsafe {
        npgo_ios_save_mc_file(
            ticket,
            c_name.as_ptr(),
            c_mime.as_ptr(),
            bytes.as_ptr(),
            bytes.len(),
        )
    };
    if ok {
        Ok(ticket)
    } else {
        Err(ERROR.to_owned())
    }
}

pub fn take_mc_saved() -> Option<(i64, super::McSaveResult)> {
    MC_SAVE.lock().ok()?.take()
}

pub fn open_sso(url: &str, _render_mode: &str) -> Result<(), String> {
    let c_url = CString::new(url).map_err(|_| "invalid SSO URL".to_owned())?;
    if unsafe { npgo_ios_open_sso(c_url.as_ptr(), false, false, false) } {
        Ok(())
    } else {
        Err("Could not open sign-in sheet.".to_owned())
    }
}

pub fn open_sso_auto(url: &str, auto_login: bool, _render_mode: &str) -> Result<(), String> {
    let c_url = CString::new(url).map_err(|_| "invalid SSO URL".to_owned())?;
    if auto_login {
        unsafe { npgo_ios_start_background_refresh(c_url.as_ptr()) };
        return Ok(());
    }
    if unsafe { npgo_ios_open_sso(c_url.as_ptr(), false, false, true) } {
        Ok(())
    } else {
        Err("Could not open sign-in sheet.".to_owned())
    }
}

pub fn cancel_background_refresh() {
    unsafe { npgo_ios_cancel_background_refresh() };
}

pub fn stored_web_session_probe() -> StoredWebSession {
    if !INITIALISED.load(Ordering::Acquire) {
        return StoredWebSession::NoPlatformHandle;
    }
    let Some(cookies) = take_owned_c_string(unsafe { npgo_ios_stored_npgo_cookies() }) else {
        return StoredWebSession::EmptyJar;
    };
    if cookies.trim().is_empty() {
        StoredWebSession::EmptyJar
    } else if !cookies.contains(crate::NPGO_SESSION_COOKIE) {
        StoredWebSession::CookieNames(crate::cookie_names(&cookies))
    } else {
        StoredWebSession::Found(WebSession {
            cookies,
            url: String::new(),
            name: None,
        })
    }
}

pub fn start_web_session_probe() -> super::WebSessionProbe {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("npgo-cookie-probe".to_owned())
        .spawn(move || {
            let _ = tx.send(stored_web_session_probe());
            super::wake_ui();
        });
    super::WebSessionProbe::from_receiver(rx)
}

pub fn clear_apprewrite_auth_cookies() -> Result<bool, String> {
    Ok(unsafe { npgo_ios_clear_npgo_session_cookies() })
}

pub fn restore_apprewrite_auth_cookies(header: &str) -> Result<bool, String> {
    let c_header = CString::new(header).map_err(|_| "invalid cookie header".to_owned())?;
    Ok(unsafe { npgo_ios_restore_npgo_session_cookies(c_header.as_ptr()) })
}

pub fn export_identity_cookies() -> Result<String, String> {
    Ok(take_owned_c_string(unsafe { npgo_ios_export_identity_cookies() }).unwrap_or_default())
}

pub fn restore_identity_cookies(snapshot: &str) -> Result<bool, String> {
    let c_snapshot = CString::new(snapshot).map_err(|_| "invalid identity snapshot".to_owned())?;
    Ok(unsafe { npgo_ios_restore_identity_cookies(c_snapshot.as_ptr()) })
}

pub fn sync_ipl_reminders(reminders: &[PlannedReminder]) -> Result<(), String> {
    let payload = crate::payload_json(reminders);
    let c_payload = CString::new(payload).map_err(|_| "invalid reminder payload".to_owned())?;
    if unsafe { npgo_ios_sync_ipl_reminders(c_payload.as_ptr()) } {
        Ok(())
    } else {
        Err("Could not schedule iOS local notifications".to_owned())
    }
}

pub fn clear_ipl_reminders() -> Result<(), String> {
    if unsafe { npgo_ios_clear_ipl_reminders() } {
        Ok(())
    } else {
        Err("Could not clear iOS local notifications".to_owned())
    }
}

pub fn request_notification_permission() -> Result<(), String> {
    if unsafe { npgo_ios_request_notification_permission() } {
        Ok(())
    } else {
        Err("Could not request iOS notification permission".to_owned())
    }
}

pub fn start_scan(options: ScanOptions) -> Result<(), String> {
    crate::scan::set_speedup_flags(options);
    crate::scan::clear_scan_result();
    if let Ok(mut slot) = SCAN_CLOSED.lock() {
        *slot = None;
    }
    if unsafe { npgo_ios_start_scan(options.enhanced_detection, options.speedup_cam) } {
        Ok(())
    } else {
        Err("Could not open the iOS camera scanner.".to_owned())
    }
}

pub fn take_scan_closed() -> Option<Option<String>> {
    match SCAN_CLOSED.lock() {
        Ok(mut slot) => slot.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    }
}

/// iOS does not allow direct APK/IPA installation via PackageInstaller.
pub fn install_apk(_path: &str) -> Result<(), String> {
    Err("Direct in-app package installation is not supported on iOS; open the release page to download the IPA for sideloading.".to_owned())
}

pub fn can_install_packages() -> bool {
    false
}

pub fn open_install_permission_settings() {}

pub fn take_back_pressed() -> bool {
    false
}

pub fn take_resumed() -> bool {
    RESUMED.swap(false, Ordering::AcqRel)
}

pub fn take_splash_gif_changed() -> bool {
    SPLASH_GIF_CHANGED.swap(false, Ordering::AcqRel)
}

pub fn take_sso_cancelled() -> bool {
    match SSO_CANCELLED.lock() {
        Ok(mut slot) => std::mem::replace(&mut *slot, false),
        Err(poisoned) => std::mem::replace(&mut *poisoned.into_inner(), false),
    }
}

pub fn take_web_session() -> Option<WebSession> {
    match WEB_SESSION.lock() {
        Ok(mut slot) => slot.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    }
}

pub fn clear_web_session() {
    match WEB_SESSION.lock() {
        Ok(mut slot) => *slot = None,
        Err(poisoned) => *poisoned.into_inner() = None,
    }
}

pub fn take_sso_callback() -> Option<SsoCallback> {
    match CALLBACK.lock() {
        Ok(mut slot) => slot.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    }
}

pub fn clear_sso_callback() {
    match CALLBACK.lock() {
        Ok(mut slot) => *slot = None,
        Err(poisoned) => *poisoned.into_inner() = None,
    }
}

fn store_callback(uri: &str, cookies: &str) {
    let is_callback = uri.starts_with(&format!("{SSO_CALLBACK_PACKAGE}://"))
        || uri.starts_with(&format!("{SSO_PACKAGE}://"));
    if !is_callback {
        return;
    }
    let callback = SsoCallback {
        uri: uri.to_owned(),
        cookies: cookies.to_owned(),
    };
    match CALLBACK.lock() {
        Ok(mut slot) => *slot = Some(callback),
        Err(poisoned) => *poisoned.into_inner() = Some(callback),
    }
    super::wake_ui();
}

unsafe fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
}

// --- Callbacks invoked from Swift / Objective-C ---

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_resumed() {
    RESUMED.store(true, Ordering::Release);
    super::wake_ui();
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_insets_or_theme_changed() {
    super::wake_ui();
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_open_url(uri: *const c_char) {
    let uri_text = unsafe { cstr_to_string(uri) };
    if uri_text.is_empty() {
        return;
    }
    if uri_text.starts_with(&format!("{SSO_PACKAGE}://")) {
        store_callback(&uri_text, "");
    } else if crate::scan::parse_attendance_qr(&uri_text).is_ok() {
        crate::scan::accept_external_scan(&uri_text);
        super::wake_ui();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_sso_callback(uri: *const c_char, cookies: *const c_char) {
    let uri_text = unsafe { cstr_to_string(uri) };
    let cookie_text = unsafe { cstr_to_string(cookies) };
    store_callback(&uri_text, &cookie_text);
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_web_session(
    cookies: *const c_char,
    url: *const c_char,
    name: *const c_char,
) {
    let cookie_text = unsafe { cstr_to_string(cookies) };
    if cookie_text.trim().is_empty() {
        return;
    }
    let url_text = unsafe { cstr_to_string(url) };
    let name_text = unsafe { cstr_to_string(name) };
    let name = if name_text.trim().is_empty() {
        None
    } else {
        Some(name_text.trim().to_owned())
    };
    let session = WebSession {
        cookies: cookie_text,
        url: url_text,
        name,
    };
    match WEB_SESSION.lock() {
        Ok(mut slot) => *slot = Some(session),
        Err(poisoned) => *poisoned.into_inner() = Some(session),
    }
    super::wake_ui();
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_sso_cancelled() {
    match SSO_CANCELLED.lock() {
        Ok(mut slot) => *slot = true,
        Err(poisoned) => *poisoned.into_inner() = true,
    }
    super::wake_ui();
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_splash_gif_changed() {
    SPLASH_GIF_CHANGED.store(true, Ordering::Release);
    super::wake_ui();
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_mc_picked(
    ticket: i64,
    status: i32,
    name: *const c_char,
    bytes: *const u8,
    len: usize,
) {
    const READ_ERROR: &str = "Could not read the selected attachment.";
    const SIZE_ERROR: &str = "Choose a non-empty file up to 2 MB.";
    let result = match status {
        0 => None,
        1 if !name.is_null() && !bytes.is_null() && (1..=2 * 1024 * 1024).contains(&len) => {
            let file_name = unsafe { cstr_to_string(name) };
            let data = unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec();
            Some(Ok((file_name, data)))
        }
        1 | 2 => Some(Err(SIZE_ERROR)),
        3 => Some(Err("Could not open the iOS document picker.")),
        _ => Some(Err(READ_ERROR)),
    };
    if let Ok(mut slot) = MC_PICK.lock() {
        if slot.as_ref().is_none_or(|(prev, _)| ticket >= *prev) {
            *slot = Some((ticket, result));
        }
    }
    super::wake_ui();
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_mc_saved(ticket: i64, status: i32) {
    let result = match status {
        1 => super::McSaveResult::Saved,
        2 => super::McSaveResult::Failed,
        _ => super::McSaveResult::Cancelled,
    };
    if let Ok(mut slot) = MC_SAVE.lock() {
        if slot.as_ref().is_none_or(|(prev, _)| ticket >= *prev) {
            *slot = Some((ticket, result));
        }
    }
    super::wake_ui();
}

#[unsafe(no_mangle)]
pub extern "C" fn npgo_ios_on_scan_closed(error_message: *const c_char) {
    let text = unsafe { cstr_to_string(error_message) };
    let value = if text.trim().is_empty() {
        None
    } else {
        Some(text.trim().to_owned())
    };
    match SCAN_CLOSED.lock() {
        Ok(mut slot) => *slot = Some(value),
        Err(poisoned) => *poisoned.into_inner() = Some(value),
    }
    super::wake_ui();
}
