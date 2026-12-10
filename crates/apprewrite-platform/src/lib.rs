//! Platform-specific helpers. Unsafe JNI lives in `android.rs` and `scan.rs`;
//! the host build is a no-op shim.

use std::sync::OnceLock;

use serde::Serialize;

/// The app's package id; also an external deep-link callback scheme.
pub const SSO_PACKAGE: &str = "com.apprewrite.npgo";
/// Original package callback scheme accepted by the existing SSO flow.
pub const SSO_CALLBACK_PACKAGE: &str = "sg.edu.np.npgo";

/// A concrete alarm plus the notification it should post. Kept here so the
/// platform has no dependency on the service's reminder planner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedReminder {
    pub dedupe_key: String,
    pub request_code: i32,
    pub title: String,
    pub body: String,
    pub trigger_at_millis: i64,
    pub lesson_at_millis: i64,
}

pub mod browser;
pub mod qr_guide;
pub mod scan;

pub fn payload_json(reminders: &[PlannedReminder]) -> String {
    serde_json::to_string(reminders).unwrap_or_else(|_| "[]".to_owned())
}

/// One-shot startup phase timing for the `AppRewriteStartup` logcat tag. The
/// origin is the first call (`android_main`); phases log elapsed ms from
/// native startup. Phase names and durations only: never log paths beyond the
/// app data dir, session values, cookies or URLs.
pub mod startup {
    use std::sync::Once;
    use std::sync::OnceLock;
    use std::time::Instant;

    pub const TAG: &str = "AppRewriteStartup";

    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    static FIRST_UI_FRAME: Once = Once::new();

    /// The process-wide startup instant.
    pub fn origin() -> Instant {
        *ORIGIN.get_or_init(Instant::now)
    }

    /// Log a phase with elapsed time since the startup origin.
    pub fn mark(phase: &str) {
        log::info!(target: TAG, "{phase}: +{} ms", elapsed_ms());
    }

    /// Log a phase plus how long that phase itself took.
    pub fn mark_since(phase: &str, since: Instant) {
        log::info!(
            target: TAG,
            "{phase}: +{} ms (took {} ms)",
            elapsed_ms(),
            since.elapsed().as_millis()
        );
    }

    /// First `App::ui` pass; later passes stay silent.
    pub fn mark_first_ui_frame() {
        FIRST_UI_FRAME.call_once(|| mark("first App::ui frame"));
    }

    fn elapsed_ms() -> u128 {
        origin().elapsed().as_millis()
    }
}

/// UI wake-up handle registered by the app shell. Android callbacks run on the
/// Java/UI thread outside egui's frame loop, so they must request a repaint
/// explicitly or an idle app would ignore them until the next event.
static REPAINT_CONTEXT: OnceLock<egui::Context> = OnceLock::new();

pub fn register_repaint_context(ctx: &egui::Context) {
    // `App::ui` registers on every pass; the first marks the first frame handed to egui.
    startup::mark_first_ui_frame();
    let _ = REPAINT_CONTEXT.set(ctx.clone());
}

pub fn wake_ui() {
    if let Some(ctx) = REPAINT_CONTEXT.get() {
        ctx.request_repaint();
    }
}

pub type McPick = Option<Result<(String, Vec<u8>), &'static str>>;

/// Result of the system save dialog for a downloaded MC attachment. Cancelled
/// is not an error and should not produce a notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McSaveResult {
    Cancelled,
    Saved,
    Failed,
}

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn pick_mc_file() -> Result<i64, &'static str> {
    Err("The medical certificate picker is available on mobile.")
}

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn take_mc_pick() -> Option<(i64, McPick)> {
    None
}

/// Hand attachment bytes to the system save dialog. The host has no document
/// provider, so it fails without keeping the bytes.
#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn save_mc_file(_name: &str, _mime: &str, _bytes: &[u8]) -> Result<i64, String> {
    Err("Saving medical certificate attachments is available on mobile.".to_owned())
}

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn take_mc_saved() -> Option<(i64, McSaveResult)> {
    None
}

#[cfg(target_os = "android")]
pub use android::{pick_mc_file, save_mc_file, take_mc_pick, take_mc_saved};

#[cfg(target_os = "ios")]
pub use ios::{pick_mc_file, save_mc_file, take_mc_pick, take_mc_saved};

#[cfg(target_os = "ios")]
pub fn take_scan_closed() -> Option<Option<String>> {
    ios::take_scan_closed()
}

#[cfg(not(target_os = "ios"))]
pub fn take_scan_closed() -> Option<Option<String>> {
    None
}

/// The only NPGo platform cookies cleared on an automatic session refresh.
/// Microsoft/IdP cookies and all unrelated hosts are never touched.
pub const NPGO_AUTH_COOKIES: &[&str] = &["nr1Users", "nr2Users", "ASP.NET_SessionId", "Users.sid"];
pub const NPGO_SESSION_COOKIE: &str = "nr2Users";

/// The URI delivered by the platform plus the cookie header captured with it.
/// The WebView keeps its own authenticated cookie jar, so the Rust `reqwest`
/// client cannot see those cookies unless they are handed off explicitly.
#[derive(Clone, PartialEq, Eq)]
pub struct SsoCallback {
    pub uri: String,
    pub cookies: String,
}

fn redacted(value: &str) -> &'static str {
    if value.is_empty() {
        "<empty>"
    } else {
        "<redacted>"
    }
}

/// The callback URI carries the authorization code and the header carries
/// the session: neither is printed.
impl std::fmt::Debug for SsoCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SsoCallback")
            .field("uri", &redacted(&self.uri))
            .field("cookies", &redacted(&self.cookies))
            .finish()
    }
}

impl std::fmt::Debug for WebSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSession")
            .field("cookies", &redacted(&self.cookies))
            .field("url", &self.url)
            .field("name", &self.name)
            .finish()
    }
}

/// Web-session return leg, distinct from the callback-query path. The WebView
/// completed "Login with email" on the NPGo site; the URL and cookie header
/// are handed to Rust to be adopted as a session. The URL is empty when the
/// session was read straight from the cookie jar; it is diagnostic only and
/// never authorizes.
#[derive(Clone, PartialEq, Eq)]
pub struct WebSession {
    pub cookies: String,
    pub url: String,
    /// Display name from the authenticated dashboard; `None` when unavailable.
    /// Metadata only — never sent to the server.
    pub name: Option<String>,
}

/// Result of a direct read of the WebView cookie jar, kept distinct from a
/// usable session so the launch path can tell "not yet readable" from "no
/// session". Diagnostics are names/flags only; cookie values never appear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredWebSession {
    Found(WebSession),
    /// The process-wide Android app handle was not initialised.
    NoPlatformHandle,
    /// The JNI call failed; the detail never contains cookie values.
    JniError(String),
    /// The jar returned no NPGo cookie header at all.
    EmptyJar,
    /// The jar had cookies, but no `nr2Users` session; names are diagnostic.
    CookieNames(String),
}

impl StoredWebSession {
    pub fn session(self) -> Option<WebSession> {
        match self {
            Self::Found(session) => Some(session),
            _ => None,
        }
    }

    /// Name-only diagnostic used for the bounded launch warm-up log.
    pub fn diagnostic(&self) -> String {
        match self {
            Self::Found(_) => "session cookie present".to_owned(),
            Self::NoPlatformHandle => "platform handle missing".to_owned(),
            Self::JniError(err) => format!("JNI error: {err}"),
            Self::EmptyJar => "empty jar".to_owned(),
            Self::CookieNames(names) => format!("cookie names present: {names}"),
        }
    }
}

/// A WebView cookie-jar read running off the frame thread. The platform starts
/// the worker (JNI + Chromium cookie store can take seconds on a cold process)
/// and the caller polls it without blocking. `try_take` is `None` while the read
/// is still running, so a slow jar never delays a frame.
#[derive(Debug)]
pub struct WebSessionProbe {
    rx: std::sync::mpsc::Receiver<StoredWebSession>,
}

impl WebSessionProbe {
    pub(crate) fn from_receiver(rx: std::sync::mpsc::Receiver<StoredWebSession>) -> Self {
        Self { rx }
    }

    /// Non-blocking result. A stopped worker is reported as a JNI error so the
    /// caller retries inside its warm-up bound instead of waiting forever.
    pub fn try_take(&self) -> Option<StoredWebSession> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(StoredWebSession::JniError(
                "cookie probe thread stopped".to_owned(),
            )),
        }
    }
}

/// Bracketed cookie names from a `Cookie` header; values are never retained.
pub fn cookie_names(header: &str) -> String {
    let names: Vec<&str> = header
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .map(|(name, _)| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        "[]".to_owned()
    } else {
        format!("[{}]", names.join(", "))
    }
}

/// Mobile platforms can refresh a session in a hidden WebView.
pub const SUPPORTS_BACKGROUND_REFRESH: bool = cfg!(any(target_os = "android", target_os = "ios"));

#[cfg(target_os = "android")]
pub mod android;
#[cfg(target_os = "ios")]
pub mod ios;
#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub mod host;

#[cfg(target_os = "android")]
pub use android::{
    app_version_code, cache_dir, can_install_packages, cancel_background_refresh,
    clear_apprewrite_auth_cookies, clear_sso_callback, clear_web_session, copy_to_clipboard,
    export_identity_cookies, ime_inset, init, install_apk,
    open_install_permission_settings, open_sso, open_sso_auto, open_url, pick_splash_gif,
    reset_splash_gif, restore_apprewrite_auth_cookies, restore_identity_cookies,
    set_system_bars_dark, start_web_session_probe, stored_web_session_probe,
    system_animations_enabled, system_dark_mode, take_back_pressed, take_resumed,
    take_splash_gif_changed, take_sso_callback, take_sso_cancelled, take_web_session,
    window_insets,
};
#[cfg(target_os = "ios")]
pub use ios::{
    app_version_code, cache_dir, can_install_packages, cancel_background_refresh,
    clear_apprewrite_auth_cookies, clear_sso_callback, clear_web_session, copy_to_clipboard,
    export_identity_cookies, ime_inset, init, install_apk,
    open_install_permission_settings, open_sso, open_sso_auto, open_url, pick_splash_gif,
    reset_splash_gif, restore_apprewrite_auth_cookies, restore_identity_cookies,
    set_system_bars_dark, start_web_session_probe, stored_web_session_probe,
    system_animations_enabled, system_dark_mode, take_back_pressed, take_resumed,
    take_splash_gif_changed, take_sso_callback, take_sso_cancelled, take_web_session,
    window_insets,
};
#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub use host::{
    app_version_code, cache_dir, can_install_packages, cancel_background_refresh,
    clear_apprewrite_auth_cookies, clear_sso_callback, clear_web_session, copy_to_clipboard,
    export_identity_cookies, ime_inset, install_apk, open_install_permission_settings,
    open_sso, open_sso_auto, open_url, pick_splash_gif, reset_splash_gif,
    restore_apprewrite_auth_cookies, restore_identity_cookies, set_stored_web_session,
    set_system_bars_dark, start_web_session_probe, stored_web_session_probe, system_dark_mode,
    take_back_pressed, take_identity_restores, take_resumed, take_splash_gif_changed,
    take_sso_callback, take_sso_cancelled, take_web_session, window_insets,
};

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn system_animations_enabled() -> bool {
    true
}

/// Convenience wrapper for callers that only need a usable session.
pub fn stored_web_session() -> Option<WebSession> {
    stored_web_session_probe().session()
}

/// Replace the pending IPL lesson alarms with `reminders`. Android/iOS cancel the
/// previous alarms/notifications before installing the new plan, so a refresh,
/// shortened schedule or empty reply cannot leave a duplicate or stale reminder.
#[cfg(target_os = "android")]
pub fn sync_ipl_reminders(reminders: &[PlannedReminder]) -> Result<(), String> {
    android::sync_ipl_reminders(reminders)
}

#[cfg(target_os = "ios")]
pub fn sync_ipl_reminders(reminders: &[PlannedReminder]) -> Result<(), String> {
    ios::sync_ipl_reminders(reminders)
}

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn sync_ipl_reminders(_reminders: &[PlannedReminder]) -> Result<(), String> {
    Ok(())
}

/// Cancel every IPL lesson alarm. Called on sign-out and before a new live
/// session so one student's schedule is never shown to another.
#[cfg(target_os = "android")]
pub fn clear_ipl_reminders() -> Result<(), String> {
    android::clear_ipl_reminders()
}

#[cfg(target_os = "ios")]
pub fn clear_ipl_reminders() -> Result<(), String> {
    ios::clear_ipl_reminders()
}

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn clear_ipl_reminders() -> Result<(), String> {
    Ok(())
}

/// Ask for notification runtime permission once per install.
#[cfg(target_os = "android")]
pub fn request_notification_permission() -> Result<(), String> {
    android::request_notification_permission()
}

#[cfg(target_os = "ios")]
pub fn request_notification_permission() -> Result<(), String> {
    ios::request_notification_permission()
}

#[cfg(all(not(target_os = "android"), not(target_os = "ios")))]
pub fn request_notification_permission() -> Result<(), String> {
    Ok(())
}

/// System-bar and display-cutout insets in **device pixels**, one value per
/// side. Android reads them from the live window, the host shim reports zero,
/// and egui consumes them after conversion to points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Insets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Insets {
    pub const ZERO: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    /// Convert device pixels to whole egui points. Rounding up keeps content
    /// out of the system bars even when the conversion leaves a fraction of a
    /// point; negative/unusable values collapse to zero. `Margin` stores `i8`
    /// points, so the result saturates at that limit.
    pub fn to_points(self, pixels_per_point: f32) -> egui::Margin {
        if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
            return egui::Margin::ZERO;
        }
        let point = |px: i32| -> i8 {
            if px <= 0 {
                return 0;
            }
            (px as f32 / pixels_per_point)
                .ceil()
                .clamp(0.0, i8::MAX as f32) as i8
        };
        egui::Margin {
            left: point(self.left),
            right: point(self.right),
            top: point(self.top),
            bottom: point(self.bottom),
        }
    }
}

/// A stable, non-identifying device label used in local settings only.
pub fn device_label() -> &'static str {
    if cfg!(target_os = "android") {
        "android-native-activity"
    } else if cfg!(target_os = "ios") {
        "ios-uikit"
    } else {
        "linux-desktop"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insets_convert_pixels_to_points_rounding_up() {
        // Device evidence: 1216x2688 at 3.25 ppp, status bar inset 107 px.
        let margin = Insets {
            left: 0,
            top: 107,
            right: 0,
            bottom: 0,
        }
        .to_points(3.25);
        assert_eq!(margin.top, 33);
        assert_eq!(margin.left, 0);
        assert_eq!(margin.right, 0);
        assert_eq!(margin.bottom, 0);
    }

    #[test]
    fn insets_apply_every_side_and_clamp() {
        let margin = Insets {
            left: 1,
            top: 33,
            right: 65,
            bottom: 98,
        }
        .to_points(3.25);
        assert_eq!(
            margin,
            egui::Margin {
                left: 1,
                top: 11,
                right: 20,
                bottom: 31,
            }
        );
        // egui::Margin stores i8 points; a huge pixel inset saturates.
        assert_eq!(
            Insets {
                top: 10_000,
                ..Insets::ZERO
            }
            .to_points(1.0)
            .top,
            i8::MAX
        );
    }

    #[test]
    fn zero_and_invalid_inputs_are_safe() {
        assert_eq!(Insets::ZERO.to_points(3.25), egui::Margin::ZERO);
        assert_eq!(Insets::ZERO.to_points(0.0), egui::Margin::ZERO);
        assert_eq!(Insets::ZERO.to_points(f32::NAN), egui::Margin::ZERO);
        let negative = Insets {
            left: -12,
            top: -8,
            right: -4,
            bottom: -1,
        };
        assert_eq!(negative.to_points(3.25), egui::Margin::ZERO);
    }
}
