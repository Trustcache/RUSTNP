//! Android platform helpers. Unsafe JNI lives here and in `scan.rs`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use jni::JValue;
use jni::jni_sig;
use jni::jni_str;
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::refs::Reference;
use jni::strings::JNIStr;
use jni::sys::jobject;
use winit::platform::android::activity::AndroidApp;

use crate::{PlannedReminder, SSO_CALLBACK_PACKAGE, SSO_PACKAGE};

use super::browser::{BrowserTarget, NO_BROWSER_MESSAGE, browser_target, fallback_packages};
use super::{Insets, SsoCallback, StoredWebSession, WebSession};
const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
/// `PackageManager.MATCH_DEFAULT_ONLY`: consider only default-category handlers.
const MATCH_DEFAULT_ONLY: i32 = 0x0001_0000;
/// `WindowInsets.getInsets(int)` and `WindowInsets.Type` arrived in API 30.
const API_GET_INSETS: i32 = 30;
/// `Configuration.uiMode` night bits. Available since API 8; the manifest
/// declares `uiMode` in `configChanges`, so a system switch does not recreate
/// the native activity.
const UI_MODE_NIGHT_MASK: i32 = 0x30;
const UI_MODE_NIGHT_YES: i32 = 0x20;
/// Cached `uiMode` answer: unknown/light/dark. Reading `Resources` on every
/// frame would add JNI work to an idle app, so the value is refreshed only when
/// Java reports a configuration change.
const THEME_UNKNOWN: u8 = 0;
const THEME_LIGHT: u8 = 1;
const THEME_DARK: u8 = 2;

/// Process-wide handle kept so `open_url` and `open_sso` can start an activity
/// from the UI thread without threading `AndroidApp` through every screen.
static APP: OnceLock<AndroidApp> = OnceLock::new();
/// Latest callback delivered by `MainActivity`. `None` means nothing pending.
/// The cookie header is empty for deep links and populated by SsoActivity.
static CALLBACK: Mutex<Option<SsoCallback>> = Mutex::new(None);
/// Latest authenticated web session delivered by `SsoActivity`. Kept separate
/// from `CALLBACK`: the site URL is context, never an authorization code.
static WEB_SESSION: Mutex<Option<WebSession>> = Mutex::new(None);
/// WebView closed without a hand-off; consumed by the UI loop so a cancelled
/// refresh never leaves `sso.pending` set.
static SSO_CANCELLED: Mutex<bool> = Mutex::new(false);
/// Set by `MainActivity.onBackPressed()`, consumed once per frame by the shell.
static BACK_PRESSED: AtomicBool = AtomicBool::new(false);
/// Set by `MainActivity.onResume()`. The shell refreshes app-wide data on the
/// next frame, whatever screen (or separate scanner activity) was showing.
static RESUMED: AtomicBool = AtomicBool::new(false);
/// Set when the Android document picker finished writing a custom splash.
static SPLASH_GIF_CHANGED: AtomicBool = AtomicBool::new(false);
/// Cached `Configuration.uiMode` night flag. Starts dirty because the first
/// frame has never read the device configuration.
static SYSTEM_THEME: AtomicU8 = AtomicU8::new(THEME_UNKNOWN);
static SYSTEM_THEME_DIRTY: AtomicBool = AtomicBool::new(true);

/// Called once from `android_main`.
pub fn init(app: AndroidApp) {
    // A second call is harmless (e.g. if the runtime restarts in-process).
    let _ = APP.set(app);
    // Binder read off the first frame; poll_update retries until it lands.
    start_version_probe();
}

/// Prefer NativeActivity's reported internal data path. If the NDK does not
/// expose it, fall back to `Context.getFilesDir()` through JNI.
pub fn data_dir(app: &AndroidApp) -> Option<PathBuf> {
    if let Some(path) = app.internal_data_path() {
        return Some(path);
    }
    files_dir_via_jni(app)
}

fn files_dir_via_jni(app: &AndroidApp) -> Option<PathBuf> {
    // SAFETY: `vm_as_ptr` points to the running Java VM. `AndroidApp` keeps
    // the borrowed JNI activity reference valid for this call. The pointer's
    // validity does not imply that the activity is still the current one.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<PathBuf> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let file = env
            .call_method(
                activity,
                jni_str!("getFilesDir"),
                jni_sig!("()Ljava/io/File;"),
                &[],
            )?
            .l()?;
        let path = env
            .call_method(
                file,
                jni_str!("getAbsolutePath"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        // SAFETY: `getAbsolutePath` is declared to return java.lang.String; the
        // raw local reference is consumed once and not reused.
        let path = unsafe { JString::from_raw(env, path.into_raw().cast()) };
        let text = path.try_to_string(env)?;
        Ok(PathBuf::from(text))
    })
    .ok()
}

/// Latest window insets read from Java. Java pushes `nativeOnInsetsChanged`
/// for every change (bars, cutout, rotation, keyboard), so the frame loop only
/// copies this value; without the cache it did a full JNI round trip per frame.
static WINDOW_INSETS: Mutex<Option<Insets>> = Mutex::new(None);

/// Live system-bar + display-cutout insets in device pixels, cached between
/// platform callbacks. A missing handle yields zero and is not cached, so the
/// first frame after the window exists fills it in.
pub fn window_insets() -> Insets {
    if let Ok(cached) = WINDOW_INSETS.lock()
        && let Some(insets) = *cached
    {
        return insets;
    }
    match read_window_insets() {
        Some(insets) => {
            if let Ok(mut cached) = WINDOW_INSETS.lock() {
                *cached = Some(insets);
            }
            insets
        }
        None => Insets::ZERO,
    }
}

/// Re-read the insets on the Java callback thread. Called from
/// `nativeOnInsetsChanged` and safe to call when the window is not ready.
fn refresh_window_insets() {
    if let Some(insets) = read_window_insets()
        && let Ok(mut cached) = WINDOW_INSETS.lock()
    {
        *cached = Some(insets);
    }
}

fn read_window_insets() -> Option<Insets> {
    let app = APP.get()?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<Option<Insets>> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let window = env
            .call_method(
                &activity,
                jni_str!("getWindow"),
                jni_sig!("()Landroid/view/Window;"),
                &[],
            )?
            .l()?;
        if window.is_null() {
            return Ok(None);
        }
        let decor = env
            .call_method(
                &window,
                jni_str!("getDecorView"),
                jni_sig!("()Landroid/view/View;"),
                &[],
            )?
            .l()?;
        if decor.is_null() {
            return Ok(None);
        }
        let root = env
            .call_method(
                &decor,
                jni_str!("getRootWindowInsets"),
                jni_sig!("()Landroid/view/WindowInsets;"),
                &[],
            )?
            .l()?;
        if root.is_null() {
            return Ok(None);
        }

        let build_version = env.find_class(jni_str!("android/os/Build$VERSION"))?;
        let sdk = env
            .get_static_field(&build_version, jni_str!("SDK_INT"), jni_sig!("I"))?
            .i()?;
        if sdk >= API_GET_INSETS {
            let inset_types = env.find_class(jni_str!("android/view/WindowInsets$Type"))?;
            let system_bars = env
                .call_static_method(&inset_types, jni_str!("systemBars"), jni_sig!("()I"), &[])?
                .i()?;
            let cutout = env
                .call_static_method(
                    &inset_types,
                    jni_str!("displayCutout"),
                    jni_sig!("()I"),
                    &[],
                )?
                .i()?;
            let boxed = env
                .call_method(
                    &root,
                    jni_str!("getInsets"),
                    jni_sig!("(I)Landroid/graphics/Insets;"),
                    &[JValue::Int(system_bars | cutout)],
                )?
                .l()?;
            if boxed.is_null() {
                return Ok(None);
            }
            Ok(Some(Insets {
                left: env
                    .get_field(&boxed, jni_str!("left"), jni_sig!("I"))?
                    .i()?,
                top: env.get_field(&boxed, jni_str!("top"), jni_sig!("I"))?.i()?,
                right: env
                    .get_field(&boxed, jni_str!("right"), jni_sig!("I"))?
                    .i()?,
                bottom: env
                    .get_field(&boxed, jni_str!("bottom"), jni_sig!("I"))?
                    .i()?,
            }))
        } else {
            // minSdk 28: `getInsets` is API 30, so use the deprecated per-side
            // accessors that still exist on 28/29.
            Ok(Some(Insets {
                left: int_method(env, &root, jni_str!("getSystemWindowInsetLeft"))?,
                top: int_method(env, &root, jni_str!("getSystemWindowInsetTop"))?,
                right: int_method(env, &root, jni_str!("getSystemWindowInsetRight"))?,
                bottom: int_method(env, &root, jni_str!("getSystemWindowInsetBottom"))?,
            }))
        }
    })
    .ok()
    .flatten()
}

/// Live soft-keyboard height in device pixels. Zero when the keyboard is
/// closed, on API < 30 (no `WindowInsets.Type.ime()`), or when the JNI/window
/// lookup is unavailable. Called only while a modal is open.
pub fn ime_inset() -> i32 {
    let Some(app) = APP.get() else {
        return 0;
    };
    // SAFETY: same NativeActivity lifetime contract as `window_insets`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<i32> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let window = env
            .call_method(
                &activity,
                jni_str!("getWindow"),
                jni_sig!("()Landroid/view/Window;"),
                &[],
            )?
            .l()?;
        if window.is_null() {
            return Ok(0);
        }
        let decor = env
            .call_method(
                &window,
                jni_str!("getDecorView"),
                jni_sig!("()Landroid/view/View;"),
                &[],
            )?
            .l()?;
        if decor.is_null() {
            return Ok(0);
        }
        let root = env
            .call_method(
                &decor,
                jni_str!("getRootWindowInsets"),
                jni_sig!("()Landroid/view/WindowInsets;"),
                &[],
            )?
            .l()?;
        if root.is_null() {
            return Ok(0);
        }
        let build_version = env.find_class(jni_str!("android/os/Build$VERSION"))?;
        let sdk = env
            .get_static_field(&build_version, jni_str!("SDK_INT"), jni_sig!("I"))?
            .i()?;
        if sdk < API_GET_INSETS {
            return Ok(0);
        }
        let inset_types = env.find_class(jni_str!("android/view/WindowInsets$Type"))?;
        let ime = env
            .call_static_method(&inset_types, jni_str!("ime"), jni_sig!("()I"), &[])?
            .i()?;
        let boxed = env
            .call_method(
                &root,
                jni_str!("getInsets"),
                jni_sig!("(I)Landroid/graphics/Insets;"),
                &[JValue::Int(ime)],
            )?
            .l()?;
        if boxed.is_null() {
            return Ok(0);
        }
        Ok(env
            .get_field(&boxed, jni_str!("bottom"), jni_sig!("I"))?
            .i()?)
    })
    .unwrap_or(0)
}

fn int_method(
    env: &mut jni::Env<'_>,
    object: &JObject<'_>,
    name: &JNIStr,
) -> jni::errors::Result<i32> {
    env.call_method(object, name, jni_sig!("()I"), &[])?.i()
}

/// Read `Configuration.uiMode` for the live activity. `None` means the JNI
/// value is not readable yet; the caller retries on a later frame.
fn read_system_dark_mode(app: &AndroidApp) -> Option<bool> {
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let resources = env
            .call_method(
                &activity,
                jni_str!("getResources"),
                jni_sig!("()Landroid/content/res/Resources;"),
                &[],
            )?
            .l()?;
        let configuration = env
            .call_method(
                &resources,
                jni_str!("getConfiguration"),
                jni_sig!("()Landroid/content/res/Configuration;"),
                &[],
            )?
            .l()?;
        let ui_mode = env
            .get_field(&configuration, jni_str!("uiMode"), jni_sig!("I"))?
            .i()?;
        Ok(ui_mode & UI_MODE_NIGHT_MASK == UI_MODE_NIGHT_YES)
    })
    .ok()
}

/// Device dark-mode flag used while `ThemeChoice::System` is active.
///
/// winit's Android backend reports `system_theme()` as `None`, so the activity
/// configuration is the source of truth; JNI re-reads it only when Java reports
/// a change.
pub fn system_dark_mode() -> Option<bool> {
    let dirty = SYSTEM_THEME_DIRTY.swap(false, Ordering::AcqRel);
    if dirty || SYSTEM_THEME.load(Ordering::Acquire) == THEME_UNKNOWN {
        let Some(app) = APP.get() else {
            // The handle arrives before the first frame; retry until it does.
            SYSTEM_THEME_DIRTY.store(true, Ordering::Release);
            return None;
        };
        match read_system_dark_mode(app) {
            Some(dark) => {
                SYSTEM_THEME.store(
                    if dark { THEME_DARK } else { THEME_LIGHT },
                    Ordering::Release,
                );
                Some(dark)
            }
            None => {
                // A transient JNI failure must not freeze the app in the old
                // theme; retry on the next frame.
                SYSTEM_THEME_DIRTY.store(true, Ordering::Release);
                None
            }
        }
    } else {
        match SYSTEM_THEME.load(Ordering::Acquire) {
            THEME_DARK => Some(true),
            THEME_LIGHT => Some(false),
            _ => None,
        }
    }
}

pub fn system_animations_enabled() -> bool {
    let Some(app) = APP.get() else {
        return true;
    };
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        env.call_static_method(
            jni_str!("android/animation/ValueAnimator"),
            jni_str!("areAnimatorsEnabled"),
            jni_sig!("()Z"),
            &[],
        )?
        .z()
    })
    .unwrap_or(true)
}

/// JNI entry point for `MainActivity.onConfigurationChanged`. Marks the theme
/// cache dirty and wakes the UI so the palette is re-resolved next frame.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnConfigurationChanged<
    'caller,
>(
    _env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    SYSTEM_THEME_DIRTY.store(true, Ordering::Release);
    super::wake_ui();
}

/// JNI entry point for `MainActivity`'s window-insets listener. Re-reads and
/// caches the insets off the frame loop, then wakes the UI to re-pad after
/// navigation-bar, rotation or keyboard changes.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnInsetsChanged<'caller>(
    _env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    refresh_window_insets();
    super::wake_ui();
}

/// Match the system bar icons to the app palette: dark icons over the light
/// theme, light icons over the dark one. The native surface draws behind the
/// bars, so the default icons can vanish against the app background.
pub fn set_system_bars_dark(dark: bool) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        match env.call_method(
            &activity,
            jni_str!("applySystemBarAppearance"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(dark)],
        ) {
            Ok(_) => Ok(()),
            Err(jni::errors::Error::JavaException) => {
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| format!("system bar appearance: {err}"))
}

/// Copy text through Android's clipboard service. eframe's `Context::copy_text`
/// is not wired to the Android clipboard, so the activity performs the copy.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let value = env.new_string(text)?;
        match env.call_method(
            &activity,
            jni_str!("setTextToClipboard"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&value)],
        ) {
            Ok(_) => Ok(()),
            Err(jni::errors::Error::JavaException) => {
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| format!("clipboard: {err}"))
}

/// Open the Android document picker so the student can replace the Attendance
/// splash. The picked bytes are copied into app-private storage by the
/// activity, which then signals `nativeOnSplashGifChanged`.
pub fn pick_splash_gif() -> Result<(), String> {
    call_activity_void(jni_str!("pickSplashGif")).map_err(|err| format!("splash picker: {err}"))
}

static MC_TICKET: AtomicI64 = AtomicI64::new(1);
static MC_PICK: Mutex<Option<(i64, super::McPick)>> = Mutex::new(None);

pub fn pick_mc_file() -> Result<i64, &'static str> {
    const ERROR: &str = "Could not open the Android document picker.";
    let app = APP.get().ok_or(ERROR)?;
    let ticket = MC_TICKET.fetch_add(1, Ordering::Relaxed);
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let result = env.call_method(
            &activity,
            jni_str!("pickMcFile"),
            jni_sig!("(J)V"),
            &[JValue::Long(ticket)],
        );
        if matches!(result, Err(jni::errors::Error::JavaException)) {
            env.exception_clear();
        }
        result.map(|_| ())
    })
    .map_err(|_| ERROR)?;
    Ok(ticket)
}

pub fn take_mc_pick() -> Option<(i64, super::McPick)> {
    MC_PICK.lock().ok()?.take()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnMcPicked<'caller>(
    mut env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
    ticket: i64,
    status: i32,
    name: JString<'caller>,
    bytes: JByteArray<'caller>,
) {
    const READ_ERROR: &str = "Could not read the selected attachment.";
    const SIZE_ERROR: &str = "Choose a non-empty file up to 2 MB.";
    let result = match status {
        0 => None,
        1 if !name.is_null() && !bytes.is_null() => {
            let mut picked = Err(READ_ERROR);
            let _ = env
                .with_env(|env| -> jni::errors::Result<()> {
                    picked = if (1..=2 * 1024 * 1024).contains(&bytes.len(env)?) {
                        Ok((
                            name.mutf8_chars(env)?.to_str().into_owned(),
                            env.convert_byte_array(&bytes)?,
                        ))
                    } else {
                        Err(SIZE_ERROR)
                    };
                    Ok(())
                })
                .resolve::<jni::errors::LogErrorAndDefault>();
            Some(picked)
        }
        2 => Some(Err(SIZE_ERROR)),
        3 => Some(Err("Could not open the Android document picker.")),
        _ => Some(Err(READ_ERROR)),
    };
    if let Ok(mut slot) = MC_PICK.lock() {
        if slot
            .as_ref()
            .is_none_or(|(previous, _)| ticket >= *previous)
        {
            *slot = Some((ticket, result));
        }
    }
    super::wake_ui();
}

/// Remove the custom splash and restore the bundled animation.
pub fn reset_splash_gif() -> Result<(), String> {
    call_activity_void(jni_str!("resetSplashGif")).map_err(|err| format!("splash reset: {err}"))
}

static MC_SAVE_TICKET: AtomicI64 = AtomicI64::new(1);
static MC_SAVE: Mutex<Option<(i64, super::McSaveResult)>> = Mutex::new(None);

/// Hand attachment bytes to the Java save dialog. Java holds them only until
/// the Storage Access Framework returns a destination; no cache copy is made.
pub fn save_mc_file(name: &str, mime: &str, bytes: &[u8]) -> Result<i64, String> {
    const ERROR: &str = "Could not open the Android save dialog.";
    let app = APP.get().ok_or(ERROR)?;
    let ticket = MC_SAVE_TICKET.fetch_add(1, Ordering::Relaxed);
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let name = env.new_string(name)?;
        let mime = env.new_string(mime)?;
        let bytes = env.byte_array_from_slice(bytes)?;
        let result = env.call_method(
            &activity,
            jni_str!("saveMcFile"),
            jni_sig!("(JLjava/lang/String;Ljava/lang/String;[B)V"),
            &[
                JValue::Long(ticket),
                JValue::Object(&name),
                JValue::Object(&mime),
                JValue::Object(&bytes),
            ],
        );
        if matches!(result, Err(jni::errors::Error::JavaException)) {
            env.exception_clear();
        }
        result.map(|_| ())
    })
    .map_err(|_| ERROR.to_owned())?;
    Ok(ticket)
}

pub fn take_mc_saved() -> Option<(i64, super::McSaveResult)> {
    MC_SAVE.lock().ok()?.take()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnMcSaved<'caller>(
    _env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
    ticket: i64,
    status: i32,
) {
    let result = match status {
        1 => super::McSaveResult::Saved,
        2 => super::McSaveResult::Failed,
        _ => super::McSaveResult::Cancelled,
    };
    if let Ok(mut slot) = MC_SAVE.lock() {
        if slot
            .as_ref()
            .is_none_or(|(previous, _)| ticket >= *previous)
        {
            *slot = Some((ticket, result));
        }
    }
    super::wake_ui();
}

/// Invoke a no-argument activity method on the UI thread.
fn call_activity_void(method: &'static JNIStr) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let signature = jni_sig!("()V");
        match env.call_method(&activity, method, signature, &[]) {
            Ok(_) => Ok(()),
            Err(jni::errors::Error::JavaException) => {
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| err.to_string())
}

fn string_from_java<'local>(
    env: &mut jni::Env<'local>,
    object: JObject<'local>,
) -> jni::errors::Result<String> {
    // SAFETY: callers pass the result of a method declared to return
    // java.lang.String; the local reference is consumed once.
    let text = unsafe { JString::from_raw(env, object.into_raw().cast()) };
    text.try_to_string(env)
}

/// Private cache directory for downloaded update packages.
pub fn cache_dir() -> Option<PathBuf> {
    let app = APP.get()?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<PathBuf> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let file = env
            .call_method(
                &activity,
                jni_str!("getCacheDir"),
                jni_sig!("()Ljava/io/File;"),
                &[],
            )?
            .l()?;
        let path = env
            .call_method(
                &file,
                jni_str!("getAbsolutePath"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        Ok(PathBuf::from(string_from_java(env, path)?))
    })
    .ok()
}

/// Version code of the installed package, filled once by a worker thread at
/// startup. `0` until the read completes or when the platform cannot answer;
/// callers treat `0` as "unknown" and retry on a later frame.
pub fn app_version_code() -> u64 {
    APP_VERSION_CODE.load(Ordering::Acquire)
}

static APP_VERSION_CODE: AtomicU64 = AtomicU64::new(0);

/// Read the version code off the frame thread. `PackageManager` is normally
/// fast, but it is still binder I/O and must not sit in front of the first
/// frame on a cold process.
fn start_version_probe() {
    let spawned = std::thread::Builder::new()
        .name("npgo-version-code".to_owned())
        .spawn(|| {
            let code = read_app_version_code();
            APP_VERSION_CODE.store(code, Ordering::Release);
            super::wake_ui();
        });
    let _ = spawned;
}

fn read_app_version_code() -> u64 {
    let Some(app) = APP.get() else {
        return 0;
    };
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<u64> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let code = env
            .call_method(&activity, jni_str!("appVersionCode"), jni_sig!("()J"), &[])?
            .j()?;
        Ok(u64::try_from(code).unwrap_or(0))
    })
    .unwrap_or(0)
}


/// Hand a fully downloaded and verified APK to Android's package installer.
/// The system shows its own confirmation and rejects an APK whose signing
/// certificate differs from the installed app.
pub fn install_apk(path: &str) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let value = env.new_string(path)?;
        match env.call_method(
            &activity,
            jni_str!("installUpdate"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&value)],
        ) {
            Ok(_) => Ok(()),
            Err(jni::errors::Error::JavaException) => {
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| format!("update installer: {err}"))
}

/// Whether the user has allowed this app to install packages. Installation
/// sessions fail with a `SecurityException` until the "install unknown apps"
/// toggle is enabled for NPGo.
pub fn can_install_packages() -> bool {
    let Some(app) = APP.get() else {
        return false;
    };
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let value = env.call_method(
            &activity,
            jni_str!("canInstallPackages"),
            jni_sig!("()Z"),
            &[],
        )?;
        value.z()
    })
    .unwrap_or(false)
}

/// Open the system screen that grants NPGo the "install unknown apps"
/// permission. The user toggles it and returns to the app.
pub fn open_install_permission_settings() {
    let Some(app) = APP.get() else {
        return;
    };
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        env.call_method(
            &activity,
            jni_str!("openInstallPermissionSettings"),
            jni_sig!("()V"),
            &[],
        )?;
        Ok(())
    });
}

/// Failure while opening the SSO browser: a JNI error or no eligible browser.
#[derive(Debug)]
enum OpenError {
    Jni(jni::errors::Error),
    NoBrowser,
}

impl From<jni::errors::Error> for OpenError {
    fn from(err: jni::errors::Error) -> Self {
        Self::Jni(err)
    }
}

/// `ACTION_VIEW` + BROWSABLE + NEW_TASK, built once for resolution and launch.
fn view_intent<'local>(
    env: &mut jni::Env<'local>,
    url: &str,
) -> jni::errors::Result<JObject<'local>> {
    let action = env.new_string("android.intent.action.VIEW")?;
    let category = env.new_string("android.intent.category.BROWSABLE")?;
    let uri_text = env.new_string(url)?;
    let uri_class = env.find_class(jni_str!("android/net/Uri"))?;
    let uri = env
        .call_static_method(
            uri_class,
            jni_str!("parse"),
            jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
            &[JValue::from(&uri_text)],
        )?
        .l()?;
    let intent_class = env.find_class(jni_str!("android/content/Intent"))?;
    let intent = env.new_object(
        intent_class,
        jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
        &[JValue::from(&action), JValue::from(&uri)],
    )?;
    // Browsers declare both DEFAULT and BROWSABLE for http/https VIEW filters;
    // BROWSABLE alone does not pin a handler, hence the explicit package.
    env.call_method(
        &intent,
        jni_str!("addCategory"),
        jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::from(&category)],
    )?;
    env.call_method(
        &intent,
        jni_str!("addFlags"),
        jni_sig!("(I)Landroid/content/Intent;"),
        &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
    )?;
    Ok(intent)
}

/// Package names of all resolvers, plus the system default resolver (if any).
struct Resolvers {
    candidates: Vec<String>,
    default: Option<String>,
}

/// Read `ResolveInfo.activityInfo.packageName` for one resolver, or `None` for
/// a null/unusable result.
fn resolve_package(
    env: &mut jni::Env<'_>,
    info: &JObject<'_>,
) -> jni::errors::Result<Option<String>> {
    if info.is_null() {
        return Ok(None);
    }
    let activity = env
        .get_field(
            info,
            jni_str!("activityInfo"),
            jni_sig!("Landroid/content/pm/ActivityInfo;"),
        )?
        .l()?;
    if activity.is_null() {
        return Ok(None);
    }
    let package = env
        .get_field(
            &activity,
            jni_str!("packageName"),
            jni_sig!("Ljava/lang/String;"),
        )?
        .l()?;
    if package.is_null() {
        return Ok(None);
    }
    // SAFETY: the field is declared java.lang.String; the local ref is
    // consumed once here and not reused.
    let package = unsafe { JString::from_raw(env, package.into_raw().cast()) };
    Ok(Some(package.try_to_string(env)?))
}

fn resolvers(
    env: &mut jni::Env<'_>,
    activity: &JObject<'_>,
    intent: &JObject<'_>,
) -> jni::errors::Result<Resolvers> {
    let manager = env
        .call_method(
            activity,
            jni_str!("getPackageManager"),
            jni_sig!("()Landroid/content/pm/PackageManager;"),
            &[],
        )?
        .l()?;
    // No MATCH_DEFAULT_ONLY here: enumerate everything so self and NPGo can
    // be filtered out even when they are the system default.
    let list = env
        .call_method(
            &manager,
            jni_str!("queryIntentActivities"),
            jni_sig!("(Landroid/content/Intent;I)Ljava/util/List;"),
            &[JValue::from(intent), JValue::Int(0)],
        )?
        .l()?;
    let mut candidates = Vec::new();
    if !list.is_null() {
        let size = env
            .call_method(&list, jni_str!("size"), jni_sig!("()I"), &[])?
            .i()?;
        for index in 0..size {
            let info = env
                .call_method(
                    &list,
                    jni_str!("get"),
                    jni_sig!("(I)Ljava/lang/Object;"),
                    &[JValue::Int(index)],
                )?
                .l()?;
            if let Some(package) = resolve_package(env, &info)? {
                candidates.push(package);
            }
        }
    }
    let default = env
        .call_method(
            &manager,
            jni_str!("resolveActivity"),
            jni_sig!("(Landroid/content/Intent;I)Landroid/content/pm/ResolveInfo;"),
            &[JValue::from(intent), JValue::Int(MATCH_DEFAULT_ONLY)],
        )?
        .l()?;
    let default = resolve_package(env, &default)?;
    Ok(Resolvers {
        candidates,
        default,
    })
}

/// Start the VIEW intent in one explicit package. Returns `false` only when
/// Android reports `ActivityNotFoundException`; any other JNI failure is real
/// and is propagated. The thrown exception is cleared before the next attempt,
/// otherwise it would poison every later JNI call and reach Java on return.
fn start_in_package(
    env: &mut jni::Env<'_>,
    activity: &JObject<'_>,
    intent: &JObject<'_>,
    package: &str,
) -> Result<bool, OpenError> {
    let package = env.new_string(package)?;
    env.call_method(
        intent,
        jni_str!("setPackage"),
        jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::from(&package)],
    )?;
    match env.call_method(
        activity,
        jni_str!("startActivity"),
        jni_sig!("(Landroid/content/Intent;)V"),
        &[JValue::from(intent)],
    ) {
        Ok(_) => Ok(true),
        Err(jni::errors::Error::JavaException) => {
            let throwable = env.exception_occurred();
            env.exception_clear();
            let not_found = match throwable {
                Some(throwable) => env.is_instance_of(
                    &throwable,
                    jni_str!("android/content/ActivityNotFoundException"),
                )?,
                None => false,
            };
            if not_found {
                Ok(false)
            } else {
                Err(OpenError::Jni(jni::errors::Error::JavaException))
            }
        }
        Err(err) => Err(OpenError::Jni(err)),
    }
}

/// Android 11+ may hide every browser from `queryIntentActivities` without
/// `<queries>`. Try the documented packages explicitly before giving up; a
/// successful `startActivity` is decisive and the list is tried in order.
fn try_fallback_packages(
    env: &mut jni::Env<'_>,
    activity: &JObject<'_>,
    intent: &JObject<'_>,
) -> Result<(), OpenError> {
    for package in fallback_packages() {
        if start_in_package(env, activity, intent, package)? {
            return Ok(());
        }
    }
    Err(OpenError::NoBrowser)
}

/// Open a URL in an external browser without Custom Tabs or a WebView.
/// An SSO return on the port's registered scheme arrives via MainActivity.
pub fn open_url(url: &str) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same lifetime contract as `files_dir_via_jni` above.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> Result<(), OpenError> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let intent = view_intent(env, url)?;
        let found = resolvers(env, &activity, &intent)?;
        let candidates: Vec<&str> = found.candidates.iter().map(String::as_str).collect();
        match browser_target(&candidates, found.default.as_deref()) {
            // Try the fixed fallback list if no package was selected or
            // starting the selected package reports ActivityNotFoundException.
            BrowserTarget::Package(package)
                if start_in_package(env, &activity, &intent, package)? =>
            {
                Ok(())
            }
            BrowserTarget::Package(_) | BrowserTarget::Unavailable => {
                try_fallback_packages(env, &activity, &intent)
            }
        }
    })
    .map_err(|err| match err {
        OpenError::NoBrowser => NO_BROWSER_MESSAGE.to_owned(),
        OpenError::Jni(err) => format!("open browser: {err}"),
    })
}

/// Start the in-app WebView sign-in activity with the authorize URL. No browser
/// resolution and no external intent: the IdP redirect is delivered in-process
/// by `SsoActivity` through `MainActivity.deliverCallback`. This legacy path
/// never clears the stored NPGo session.
/// `render_mode` is `"auto"`, `"hardware"` or `"software"`.
pub fn open_sso(url: &str, render_mode: &str) -> Result<(), String> {
    open_sso_intent(url, false, false, render_mode)
}

/// Start the automatic refresh. With `auto_login` the refresh runs in a
/// headless WebView owned by `MainActivity`, so the app screen stays visible;
/// Java falls back to the silent `SsoActivity` only if that cannot finish.
/// Without it, the visible sign-in window opens and clears NPGo auth cookies.
pub fn open_sso_auto(url: &str, auto_login: bool, render_mode: &str) -> Result<(), String> {
    if auto_login {
        return start_background_refresh(url, render_mode);
    }
    open_sso_intent(url, auto_login, true, render_mode)
}

fn start_background_refresh(url: &str, render_mode: &str) -> Result<(), String> {
    call_background_refresh(Some((url, render_mode)))
}

/// Stop a running headless refresh without reporting it (sign-out, manual
/// sign-in, or a new refresh). Best effort: failures are only logged.
pub fn cancel_background_refresh() {
    if let Err(err) = call_background_refresh(None) {
        log::warn!("cancel background refresh: {err}");
    }
}

fn call_background_refresh(start: Option<(&str, &str)>) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let result = match start {
            Some((url, render_mode)) => {
                let url = env.new_string(url)?;
                let render_mode = env.new_string(render_mode)?;
                env.call_method(
                    &activity,
                    jni_str!("startBackgroundRefresh"),
                    jni_sig!("(Ljava/lang/String;Ljava/lang/String;)V"),
                    &[JValue::from(&url), JValue::from(&render_mode)],
                )
            }
            None => env.call_method(
                &activity,
                jni_str!("cancelBackgroundRefresh"),
                jni_sig!("()V"),
                &[],
            ),
        };
        match result {
            Ok(_) => Ok(()),
            Err(jni::errors::Error::JavaException) => {
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| format!("background refresh: {err}"))
}

fn open_sso_intent(
    url: &str,
    auto_login: bool,
    clear_npgo: bool,
    render_mode: &str,
) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let package = env
            .call_method(
                &activity,
                jni_str!("getPackageName"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        // SAFETY: `getPackageName` is declared to return java.lang.String; the
        // raw local reference is consumed once and not reused.
        let package = unsafe { JString::from_raw(env, package.into_raw().cast()) };
        let class_name = env.new_string("com.apprewrite.npgo.SsoActivity")?;
        let extra_name = env.new_string("authorize_url")?;
        let auto_name = env.new_string("auto_login")?;
        let silent_name = env.new_string("silent")?;
        let clear_name = env.new_string("clear_npgo")?;
        let render_name = env.new_string("render_mode")?;
        let render_mode = env.new_string(render_mode)?;
        let url = env.new_string(url)?;
        let intent_class = env.find_class(jni_str!("android/content/Intent"))?;
        let intent = env.new_object(intent_class, jni_sig!("()V"), &[])?;
        env.call_method(
            &intent,
            jni_str!("setClassName"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::from(&package), JValue::from(&class_name)],
        )?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::from(&extra_name), JValue::from(&url)],
        )?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Z)Landroid/content/Intent;"),
            &[
                JValue::from(&auto_name),
                JValue::from(auto_login as jni::sys::jboolean),
            ],
        )?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Z)Landroid/content/Intent;"),
            &[
                JValue::from(&silent_name),
                JValue::from(auto_login as jni::sys::jboolean),
            ],
        )?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Z)Landroid/content/Intent;"),
            &[
                JValue::from(&clear_name),
                JValue::from(clear_npgo as jni::sys::jboolean),
            ],
        )?;
        env.call_method(
            &intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::from(&render_name), JValue::from(&render_mode)],
        )?;
        match env.call_method(
            &activity,
            jni_str!("startActivity"),
            jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::from(&intent)],
        ) {
            Ok(_) => Ok(()),
            Err(jni::errors::Error::JavaException) => {
                // Clear the pending exception: leaving it set would poison every
                // later JNI call and throw into Java on return.
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| format!("start sign-in activity: {err}"))
}

/// Read the current NPGo cookie header straight from the WebView jar; values
/// are never logged. An unreadable jar is distinguished from one without a
/// session, so the launch warm-up can retry instead of consuming its one attempt.
pub fn stored_web_session_probe() -> StoredWebSession {
    let Some(app) = APP.get() else {
        return StoredWebSession::NoPlatformHandle;
    };
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let read = vm.attach_current_thread(|env| -> jni::errors::Result<Option<String>> {
        // `FindClass` on a native-attached thread uses the system loader and
        // cannot see app classes; resolve MainActivity from the live Activity.
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        let value = env
            .call_static_method(
                class,
                jni_str!("storedNpgoCookies"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        if value.is_null() {
            return Ok(None);
        }
        // SAFETY: the Java method is declared to return java.lang.String.
        let header = unsafe { JString::from_raw(env, value.into_raw().cast()) };
        Ok(Some(header.try_to_string(env)?))
    });
    match read {
        Ok(Some(cookies)) if cookies.trim().is_empty() => StoredWebSession::EmptyJar,
        Ok(Some(cookies)) if !cookies.contains(crate::NPGO_SESSION_COOKIE) => {
            StoredWebSession::CookieNames(crate::cookie_names(&cookies))
        }
        Ok(Some(cookies)) => StoredWebSession::Found(WebSession {
            cookies,
            url: String::new(),
            name: None,
        }),
        Ok(None) => StoredWebSession::EmptyJar,
        Err(err) => StoredWebSession::JniError(err.to_string()),
    }
}

/// Run the cookie-jar read on a worker thread. On a cold process
/// `CookieManager` has to bring up the WebView provider and load the cookie
/// store from disk; doing that on the egui frame thread is what makes a launch
/// feel frozen. The caller polls [`super::WebSessionProbe`] instead.
pub fn start_web_session_probe() -> super::WebSessionProbe {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("npgo-cookie-probe".to_owned())
        .spawn(move || {
            let _ = tx.send(stored_web_session_probe());
            super::wake_ui();
        });
    if spawned.is_err() {
        // The receiver is already disconnected; `try_take` reports it as a JNI
        // error so the caller retries inside its warm-up bound.
    }
    super::WebSessionProbe::from_receiver(rx)
}

/// Clear only the platform auth cookies for NPGo. Java keeps every other
/// cookie (including Microsoft SSO) and reports whether the allowlist removal
/// actually succeeded; the caller opens the WebView only on success.
pub fn clear_apprewrite_auth_cookies() -> Result<bool, String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        // Same class-loader rule as `stored_web_session_probe`: app classes come from the Activity, not `FindClass`.
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        env.call_static_method(
            class,
            jni_str!("clearNpgoSessionCookies"),
            jni_sig!("()Z"),
            &[],
        )?
        .z()
    })
    .map_err(|err| format!("clear NPGo session cookies: {err}"))
}

/// Write a saved account's NPGo auth cookies back into the WebView jar.
/// Returns whether any allowlisted cookie was written. Values are never logged.
pub fn restore_apprewrite_auth_cookies(header: &str) -> Result<bool, String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        let value = env.new_string(header)?;
        match env.call_static_method(
            &class,
            jni_str!("restoreNpgoSessionCookies"),
            jni_sig!("(Ljava/lang/String;)Z"),
            &[JValue::Object(&value)],
        ) {
            Ok(result) => result.z(),
            Err(jni::errors::Error::JavaException) => {
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| format!("restore NPGo session cookies: {err}"))
}

/// Snapshot the Microsoft sign-in cookies (`login.microsoftonline.com`,
/// `login.live.com`) as opaque `url<TAB>header` lines for one saved account.
/// Values are never logged.
pub fn export_identity_cookies() -> Result<String, String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<String> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        let value = match env.call_static_method(
            class,
            jni_str!("exportIdentityCookies"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        ) {
            Ok(value) => value.l()?,
            Err(jni::errors::Error::JavaException) => {
                // A pending exception would poison every later JNI call.
                env.exception_clear();
                return Err(jni::errors::Error::JavaException);
            }
            Err(err) => return Err(err),
        };
        if value.is_null() {
            return Ok(String::new());
        }
        // SAFETY: the Java method is declared to return java.lang.String.
        let snapshot = unsafe { JString::from_raw(env, value.into_raw().cast()) };
        snapshot.try_to_string(env)
    })
    .map_err(|err| format!("export Microsoft sign-in cookies: {err}"))
}

/// Replace the Microsoft sign-in cookies in the WebView jar with a snapshot
/// from `export_identity_cookies` (an empty snapshot only clears them, so the
/// IdP asks who is signing in). Returns whether any cookie was written.
pub fn restore_identity_cookies(snapshot: &str) -> Result<bool, String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        let value = env.new_string(snapshot)?;
        match env.call_static_method(
            &class,
            jni_str!("restoreIdentityCookies"),
            jni_sig!("(Ljava/lang/String;)Z"),
            &[JValue::Object(&value)],
        ) {
            Ok(result) => result.z(),
            Err(jni::errors::Error::JavaException) => {
                env.exception_clear();
                Err(jni::errors::Error::JavaException)
            }
            Err(err) => Err(err),
        }
    })
    .map_err(|err| format!("restore Microsoft sign-in cookies: {err}"))
}

/// Hand the current IPL reminder plan to `MainActivity`, which delegates to
/// `IplNotificationScheduler` (resolved from the live Activity, never
/// `FindClass`). Passed as JSON so one JNI call atomically replaces the whole
/// alarm set; Java cancels stale ids before installing the new ones.
pub fn sync_ipl_reminders(reminders: &[PlannedReminder]) -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let payload = crate::payload_json(reminders);
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        let payload = env.new_string(&payload)?;
        env.call_static_method(
            &class,
            jni_str!("scheduleIplReminders"),
            jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)V"),
            &[JValue::from(&activity), JValue::from(&payload)],
        )?;
        Ok(())
    })
    .map_err(|err| format!("schedule IPL reminders: {err}"))
}

/// Cancel every pending IPL alarm. Called on sign-out and when a new live
/// session starts, so the next student never receives the previous one's
/// reminders.
pub fn clear_ipl_reminders() -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        env.call_static_method(
            &class,
            jni_str!("cancelIplReminders"),
            jni_sig!("(Landroid/app/Activity;)V"),
            &[JValue::from(&activity)],
        )?;
        Ok(())
    })
    .map_err(|err| format!("cancel IPL reminders: {err}"))
}

/// Request POST_NOTIFICATIONS once (Android 13+). The Java side records the
/// request so a denied permission is not re-prompted on every refresh.
pub fn request_notification_permission() -> Result<(), String> {
    let app = APP
        .get()
        .ok_or_else(|| "Android app handle is not initialised".to_owned())?;
    // SAFETY: same NativeActivity lifetime contract as `files_dir_via_jni`.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jobject) };
        let class = env.get_object_class(&activity)?;
        env.call_static_method(
            &class,
            jni_str!("requestIplNotificationPermission"),
            jni_sig!("(Landroid/app/Activity;)V"),
            &[JValue::from(&activity)],
        )?;
        Ok(())
    })
    .map_err(|err| format!("request notification permission: {err}"))
}

/// JNI entry point for deep links (`MainActivity.nativeOnCallback`). Never
/// panics and never throws into Java: failures are logged and the URI ignored.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnCallback<'caller>(
    mut env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
    uri: JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let uri_text = uri.mutf8_chars(env)?.to_str().into_owned();
        store_callback(&uri_text, "");
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

/// JNI entry point for attendance links opened by the system camera.
///
/// The URI is re-parsed with the same strict attendance parser as the in-app
/// scanner; anything else is ignored. The raw text never opens a URL and the
/// token is never logged.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnScannedLink<'caller>(
    mut env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
    uri: JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let uri_text = uri.mutf8_chars(env)?.to_str().into_owned();
        if crate::scan::parse_attendance_qr(&uri_text).is_ok() {
            crate::scan::accept_external_scan(&uri_text);
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

/// JNI entry point for the in-app WebView return leg. Carries the raw callback
/// URI and the WebView cookie header captured by `SsoActivity` at intercept
/// time; both are stored together for the UI loop.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnSsoCallback<'caller>(
    mut env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
    uri: JString<'caller>,
    cookies: JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let uri_text = uri.mutf8_chars(env)?.to_str().into_owned();
        let cookie_text = cookies.mutf8_chars(env)?.to_str().into_owned();
        store_callback(&uri_text, &cookie_text);
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

/// JNI entry point for the WebView web-session return leg
/// (`MainActivity.nativeOnWebSession`). `url` is diagnostic context only;
/// `name` is the dashboard display name (empty when unavailable). This entry
/// deliberately does not feed the callback-query path.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnWebSession<'caller>(
    mut env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
    cookies: JString<'caller>,
    url: JString<'caller>,
    name: JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let cookie_text = cookies.mutf8_chars(env)?.to_str().into_owned();
        let url_text = url.mutf8_chars(env)?.to_str().into_owned();
        let name_text = name.mutf8_chars(env)?.to_str().into_owned();
        if cookie_text.trim().is_empty() {
            return Ok(());
        }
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
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

/// JNI entry point for a WebView closed without a session hand-off.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnSsoCancelled<'caller>(
    _env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    match SSO_CANCELLED.lock() {
        Ok(mut slot) => *slot = true,
        Err(poisoned) => *poisoned.into_inner() = true,
    }
    super::wake_ui();
}

/// JNI entry point for `MainActivity.onBackPressed()`. The activity no longer
/// finishes on back; the Rust shell decides whether to close an overlay, go
/// back a screen, or stay on the root screen.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnBackPressed<'caller>(
    _env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    BACK_PRESSED.store(true, Ordering::Release);
    // The Java callback is outside egui's frame loop; wake an idle app so the
    // press is handled immediately.
    super::wake_ui();
}

/// Take the pending back press without blocking the UI thread.
pub fn take_back_pressed() -> bool {
    BACK_PRESSED.swap(false, Ordering::AcqRel)
}

/// JNI entry point for `MainActivity.onResume()`. Data refresh is app-wide, so
/// a resume behind the QR scanner activity also refreshes when the app returns.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnResumed<'caller>(
    _env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    RESUMED.store(true, Ordering::Release);
    super::wake_ui();
}

/// Take the pending lifecycle resume without blocking the UI thread.
pub fn take_resumed() -> bool {
    RESUMED.swap(false, Ordering::AcqRel)
}

/// JNI entry point for `MainActivity`'s splash picker result. Java has already
/// written the chosen file into the app data directory (or removed it on
/// reset); Rust only reloads it and repaints.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_apprewrite_npgo_MainActivity_nativeOnSplashGifChanged<'caller>(
    _env: jni::EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    SPLASH_GIF_CHANGED.store(true, Ordering::Release);
    super::wake_ui();
}

/// Whether the custom splash was just replaced or reset.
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

fn store_callback(uri: &str, cookies: &str) {
    // The WebView intercepts both schemes in-process. The port scheme can
    // also arrive through MainActivity's external deep-link intent.
    let is_callback = uri.starts_with(&format!("{SSO_CALLBACK_PACKAGE}://"))
        || uri.starts_with(&format!("{SSO_PACKAGE}://"));
    if !is_callback {
        return;
    }
    let callback = SsoCallback {
        uri: uri.to_owned(),
        cookies: cookies.to_owned(),
    };
    // Poisoning must not cross the JNI boundary as a panic.
    match CALLBACK.lock() {
        Ok(mut slot) => *slot = Some(callback.clone()),
        Err(poisoned) => *poisoned.into_inner() = Some(callback),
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
