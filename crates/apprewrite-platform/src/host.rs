//! Host compile shim. Android is the only runnable target; these no-ops exist
//! so target-independent unit tests can build on the host. Thread-local seams
//! fake the WebView session state for service tests.

use super::{Insets, SsoCallback, StoredWebSession, WebSession};

pub fn window_insets() -> Insets {
    Insets::ZERO
}

/// Host builds have no installed Android package, so the updater is inert; the temp dir is a stand-in.
pub fn cache_dir() -> Option<std::path::PathBuf> {
    Some(std::env::temp_dir())
}

pub fn app_version_code() -> u64 {
    0
}


pub fn install_apk(_path: &str) -> Result<(), String> {
    Err("the APK installer is only available on Android".to_owned())
}

pub fn can_install_packages() -> bool {
    false
}

pub fn open_install_permission_settings() {}

pub fn system_dark_mode() -> Option<bool> {
    None
}

pub fn take_back_pressed() -> bool {
    false
}

/// The host has no Android activity lifecycle; resume only exists on device.
pub fn take_resumed() -> bool {
    false
}

pub fn take_splash_gif_changed() -> bool {
    false
}

pub fn copy_to_clipboard(_text: &str) -> Result<(), String> {
    Err("clipboard is only wired on Android".to_owned())
}

pub fn pick_splash_gif() -> Result<(), String> {
    Err("the document picker is only available on Android".to_owned())
}

pub fn reset_splash_gif() -> Result<(), String> {
    Ok(())
}

pub fn open_url(_url: &str) -> Result<(), String> {
    Ok(())
}

pub fn open_sso(_url: &str, _render_mode: &str) -> Result<(), String> {
    Ok(())
}

pub fn open_sso_auto(_url: &str, _auto_login: bool, _render_mode: &str) -> Result<(), String> {
    Ok(())
}

pub fn cancel_background_refresh() {}

pub fn stored_web_session_probe() -> StoredWebSession {
    STORED_WEB_SESSION.with(|stored| {
        stored
            .borrow()
            .clone()
            .unwrap_or(StoredWebSession::EmptyJar)
    })
}

thread_local! {
    static STORED_WEB_SESSION: std::cell::RefCell<Option<StoredWebSession>> =
        const { std::cell::RefCell::new(None) };
}

/// Host test seam: make `stored_web_session_probe` report a chosen cold-start
/// state on this thread. `None` restores the default (an empty jar).
pub fn set_stored_web_session(result: Option<StoredWebSession>) {
    STORED_WEB_SESSION.with(|stored| *stored.borrow_mut() = result);
}

/// The seam is thread-local and the host has no real JNI work, so capture the
/// value here and deliver it through the same channel the Android build uses.
/// Callers therefore exercise the identical async path on host.
pub fn start_web_session_probe() -> super::WebSessionProbe {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = tx.send(stored_web_session_probe());
    super::WebSessionProbe::from_receiver(rx)
}

pub fn clear_apprewrite_auth_cookies() -> Result<bool, String> {
    Ok(false)
}

pub fn restore_apprewrite_auth_cookies(_header: &str) -> Result<bool, String> {
    Ok(false)
}

pub fn export_identity_cookies() -> Result<String, String> {
    Ok(String::new())
}

thread_local! {
    static IDENTITY_RESTORES: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// No jar on the host; the snapshot is recorded (per thread) so service tests
/// can see which account's Microsoft cookies would have been put back.
pub fn restore_identity_cookies(snapshot: &str) -> Result<bool, String> {
    IDENTITY_RESTORES.with(|restores| restores.borrow_mut().push(snapshot.to_owned()));
    Ok(false)
}

/// Host test seam: the snapshots passed to `restore_identity_cookies` on this
/// thread since the last call.
pub fn take_identity_restores() -> Vec<String> {
    IDENTITY_RESTORES.with(|restores| std::mem::take(&mut *restores.borrow_mut()))
}

pub fn take_sso_cancelled() -> bool {
    false
}

pub fn take_sso_callback() -> Option<SsoCallback> {
    None
}

pub fn clear_sso_callback() {}

pub fn take_web_session() -> Option<WebSession> {
    None
}

pub fn clear_web_session() {}

pub fn ime_inset() -> i32 {
    0
}

pub fn set_system_bars_dark(_dark: bool) -> Result<(), String> {
    Ok(())
}
