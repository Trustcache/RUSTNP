//! Application data directory and store opening.
//!
//! An explicit directory takes precedence. Android supplies its internal data
//! path or reports an error. Host builds default to `apprewrite` under
//! `XDG_DATA_HOME` or `$HOME/.local/share`, not a temp or working-directory fallback.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use apprewrite_core::store::{DB_FILE_NAME, Store};
use serde::{Deserialize, Serialize};

use apprewrite_api::model::{
    AttendanceRowKind, SavedTimetable, ThemeChoice, UiClass, WebViewRendering,
};

const AUTO_LOGIN_FILE: &str = "auto_login.flag";
const BARCODE_FILE: &str = "student_barcode.png";
const BARCODE_OWNER_FILE: &str = "student_barcode.owner";
/// User-supplied Attendance splash animation. Lives in app-private storage so
/// it survives an APK update (Android keeps the data directory).
const SPLASH_GIF_FILE: &str = "splash.gif";
/// Upper bound for a user-picked splash file. Enough for a short animation,
/// small enough that a mistaken pick cannot fill the data directory.
const SPLASH_GIF_MAX_BYTES: u64 = 12 * 1024 * 1024;
const TIMETABLE_FILE: &str = "timetable.json";
const SCHEDULE_CACHE_FILE: &str = "schedule.json";
const SETTINGS_FILE: &str = "settings.json";
/// Check-in results learned from a scan, kept per profile so a session or
/// process rebuild does not lose a status the server has not reported yet.
const ATTENDANCE_MARKS_FILE: &str = "attendance_marks.json";

/// Owner written into an export or import when no real student name is known.
pub const TIMETABLE_OWNER_FALLBACK: &str = "NPGo user";

/// Persist only a boolean preference. No cookie, token or URL is written here.
pub fn read_auto_login(directory: Option<&Path>) -> bool {
    let Some(directory) = directory else {
        return false;
    };
    std::fs::read_to_string(directory.join(AUTO_LOGIN_FILE))
        .map(|value| value.trim() == "1")
        .unwrap_or(false)
}

pub fn write_auto_login(directory: Option<&Path>, enabled: bool) {
    let Some(directory) = directory else {
        return;
    };
    let _ = std::fs::write(
        directory.join(AUTO_LOGIN_FILE),
        if enabled { "1" } else { "0" },
    );
}

/// Read the cached student barcode PNG, if one was stored. The caller still
/// validates that the bytes decode as an image; a corrupt cache is ignored.
pub fn read_barcode(directory: &str) -> Option<Vec<u8>> {
    if directory == "<unavailable>" {
        return None;
    }
    std::fs::read(Path::new(directory).join(BARCODE_FILE))
        .ok()
        .filter(|bytes| !bytes.is_empty())
}

/// Read the user's custom Attendance splash animation, if one was stored.
/// The caller validates that the bytes decode; a corrupt file is ignored.
pub fn read_splash_gif(directory: &str) -> Option<Vec<u8>> {
    if directory == "<unavailable>" {
        return None;
    }
    let path = Path::new(directory).join(SPLASH_GIF_FILE);
    let size = std::fs::metadata(&path).ok()?.len();
    if size == 0 || size > SPLASH_GIF_MAX_BYTES {
        return None;
    }
    std::fs::read(path).ok().filter(|bytes| !bytes.is_empty())
}

/// Remove the user's custom splash so the bundled animation is used again.
pub fn remove_splash_gif(directory: &str) {
    if directory == "<unavailable>" {
        return;
    }
    let _ = std::fs::remove_file(Path::new(directory).join(SPLASH_GIF_FILE));
}

/// Write an app-private file. On Unix the mode defaults to 0600; replacing
/// a file preserves its nonzero owner bits without granting group or other access.
///
/// The complete contents are staged in a unique temporary file in the same
/// directory, synced, closed, and only then renamed over the destination.
/// A staging failure leaves the previous file intact. Temporary-file cleanup
/// is best effort, and non-Unix replacement can remove the old file before renaming.
pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_private_file_with(path, |file| file.write_all(bytes))
}

/// Same protocol as [`write_private_file`], with the staging write supplied by
/// the caller so tests can interrupt it deterministically.
fn write_private_file_with<F>(path: &Path, fill: F) -> io::Result<()>
where
    F: FnOnce(&mut std::fs::File) -> io::Result<()>,
{
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} has no parent directory", path.display()),
            ));
        }
    };
    let mode = destination_mode(path);
    let mut collision = None;
    for attempt in 0..TEMP_ATTEMPTS {
        let temp = temp_path(parent, path, attempt);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(mode);
        }
        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                collision = Some(err);
                continue;
            }
            Err(err) => return Err(err),
        };
        let staged = (|| {
            set_private_mode(&file, mode)?;
            fill(&mut file)?;
            file.sync_all()
        })();
        // Close before renaming so platforms with mandatory sharing locks can
        // replace the destination.
        drop(file);
        let result = staged.and_then(|()| replace_file(&temp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        return result;
    }
    Err(collision.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "cannot create a unique temporary file for {}",
                path.display()
            ),
        )
    }))
}

/// Attempts before giving up on a temporary name taken by a stale writer.
const TEMP_ATTEMPTS: u32 = 8;

static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

fn temp_path(parent: &Path, path: &Path, attempt: u32) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "private".to_owned());
    let nonce = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        ".{name}.tmp-{}-{nonce}-{attempt}",
        std::process::id()
    ))
}

/// Mode for a private file. Preserve an existing destination's nonzero owner
/// bits, otherwise use 0600. Never grant group or other access.
#[cfg(unix)]
fn destination_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .ok()
        .map(|metadata| metadata.permissions().mode() & 0o700)
        .filter(|mode| *mode != 0)
        .unwrap_or(0o600)
}

#[cfg(not(unix))]
fn destination_mode(_path: &Path) -> u32 {
    0o600
}

#[cfg(unix)]
fn set_private_mode(file: &std::fs::File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_private_mode(_file: &std::fs::File, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn replace_file(temp: &Path, destination: &Path) -> io::Result<()> {
    std::fs::rename(temp, destination)
}

#[cfg(not(unix))]
fn replace_file(temp: &Path, destination: &Path) -> io::Result<()> {
    // Try rename first. On specific errors, remove the destination and retry;
    // the fallback is non-atomic and a failed retry can leave no destination.
    match std::fs::rename(temp, destination) {
        Ok(()) => Ok(()),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
            ) =>
        {
            std::fs::remove_file(destination)?;
            std::fs::rename(temp, destination)
        }
        Err(err) => Err(err),
    }
}

pub fn write_barcode(directory: &str, bytes: &[u8]) {
    if directory == "<unavailable>" {
        return;
    }
    let _ = write_private_file(&Path::new(directory).join(BARCODE_FILE), bytes);
}

/// Read the identity that owns the cached barcode. The value is an opaque
/// student id or number, never a cookie, token or name, and is never logged.
pub fn read_barcode_owner(directory: &str) -> Option<String> {
    if directory == "<unavailable>" {
        return None;
    }
    let owner = std::fs::read_to_string(Path::new(directory).join(BARCODE_OWNER_FILE)).ok()?;
    let owner = owner.trim();
    (!owner.is_empty()).then(|| owner.to_owned())
}

/// Remember which student the cached barcode belongs to. Written app-private
/// (0600 on Unix) beside the PNG.
pub fn write_barcode_owner(directory: &str, owner: &str) {
    let owner = owner.trim();
    if directory == "<unavailable>" || owner.is_empty() {
        return;
    }
    let _ = write_private_file(
        &Path::new(directory).join(BARCODE_OWNER_FILE),
        owner.as_bytes(),
    );
}

/// Remove only the barcode owner metadata.
pub fn remove_barcode_owner(directory: &str) {
    if directory == "<unavailable>" {
        return;
    }
    let _ = std::fs::remove_file(Path::new(directory).join(BARCODE_OWNER_FILE));
}

/// Forget the cached barcode and its owner on sign-out. A different student
/// must never see the previous student's card, and neither file may outlive
/// that session.
pub fn remove_barcode(directory: &str) {
    if directory == "<unavailable>" {
        return;
    }
    let _ = std::fs::remove_file(Path::new(directory).join(BARCODE_FILE));
    remove_barcode_owner(directory);
}

/// Delete one account profile's per-student files (timetable, cached schedule,
/// cached check-in marks and barcode). Shared files in the same directory, such
/// as settings, are left alone.
pub fn remove_profile_files(directory: &str) {
    if directory == "<unavailable>" {
        return;
    }
    remove_barcode(directory);
    let _ = std::fs::remove_file(Path::new(directory).join(TIMETABLE_FILE));
    let _ = std::fs::remove_file(Path::new(directory).join(SCHEDULE_CACHE_FILE));
    let _ = std::fs::remove_file(Path::new(directory).join(ATTENDANCE_MARKS_FILE));
}

/// On-disk shape of `timetable.json`. Timetable data is the only thing stored
/// here: never cookies, tokens or session details.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimetableFile {
    pub custom_classes: Vec<UiClass>,
    pub saved: Vec<SavedTimetable>,
}

/// Application preferences. Diagnostics default to off so routine progress and
/// empty-result messages never clutter a normal screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsFile {
    pub show_diagnostics: bool,
    /// Show OAL rows on the main timetable. Hidden by default; OAL is still
    /// fetched when hidden so turning it back on needs no extra round trip.
    pub show_oal: bool,
    /// Sign-in WebView renderer. Auto probes the hardware path and falls back
    /// to software on devices whose WebView paints the login window black or
    /// blocks the main thread (some Android 16 builds).
    pub webview_rendering: WebViewRendering,
    /// Automatic refresh mints the NPGo SAML entry URL and loads it directly
    /// instead of booting the NPGo page and using its sign-in button. On by
    /// default (also for older files without the field); off keeps the page
    /// flow.
    pub direct_saml_refresh: bool,
    /// One-time marker: older builds saved an explicit `false` default, so
    /// direct SAML refresh is turned on once. A later explicit off is kept.
    pub direct_saml_migrated: bool,
    pub show_barcode_home: bool,
    pub show_barcode_more: bool,
    /// Attendance splash animation scale, as a percentage of its fitted size.
    /// Stored as a whole percent in `SPLASH_SCALE_MIN..=SPLASH_SCALE_MAX`.
    pub splash_scale: u8,
    /// Magnification of a custom Attendance splash picture inside its frame,
    /// as a whole percent in `SPLASH_ZOOM_MIN..=SPLASH_ZOOM_MAX`.
    pub splash_zoom: u8,
    /// Custom splash picture pan across the available crop slack, each axis a
    /// whole percent in `-100..=100`.
    pub splash_pan_x: i16,
    pub splash_pan_y: i16,
    /// Show the live Attendance animation preview on the Settings page.
    /// Hidden by default so the page stays compact.
    pub splash_preview_visible: bool,
    /// Run the on-device WeChat CNN locator in the QR scanner. Off by default:
    /// the classic finder-pattern scan is cheaper, and the neural detector is
    /// for small or distant codes it cannot find.
    pub qr_enhanced_detection: bool,
    /// Experimental: faster QR camera pipeline (no frame skipping, zero-copy
    /// direct buffer, direct QRCodeReader, center AF/AE region, tap AF trigger,
    /// and >=1080p analysis size).
    pub experimental_speedup_cam: bool,
    /// Experimental: fast full-frame `GlobalHistogramBinarizer` pass before
    /// `HybridBinarizer` fallback.
    pub experimental_camera_decode_speedup: bool,
    /// One-time marker: existing profiles were moved to System after the
    /// system-theme fix. Later explicit Light/Dark choices stay authoritative.
    pub theme_migrated_to_system: bool,
    pub theme: ThemeChoice,
    /// Selected named color theme id (`classic` keeps the built-in palette).
    pub color_theme: String,
    /// Unix seconds of the last automatic update check. `0` means the check
    /// has never run (or the app predates the updater), so the first launch
    /// after installing this build checks immediately.
    pub last_update_check: i64,
    /// Kept so settings files written by older builds load unchanged.
    pub access_migrated: bool,
}

/// The Phase B file shape kept only so an existing imported timetable is
/// migrated into the new saved library instead of being silently discarded.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct LegacyImported {
    owner: String,
    classes: Vec<UiClass>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct RawTimetableFile {
    custom_classes: Vec<UiClass>,
    saved: Vec<SavedTimetable>,
    imported: Option<LegacyImported>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            show_diagnostics: false,
            show_oal: false,
            webview_rendering: WebViewRendering::Auto,
            direct_saml_refresh: true,
            direct_saml_migrated: false,
            show_barcode_home: true,
            show_barcode_more: true,
            splash_scale: 100,
            splash_zoom: 100,
            splash_pan_x: 0,
            splash_pan_y: 0,
            splash_preview_visible: false,
            qr_enhanced_detection: false,
            experimental_speedup_cam: false,
            experimental_camera_decode_speedup: false,
            theme_migrated_to_system: false,
            theme: ThemeChoice::System,
            color_theme: "classic".to_owned(),
            last_update_check: 0,
            access_migrated: false,
        }
    }
}

/// A parsed timetable plus the number of malformed rows that were ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadedTimetable {
    pub custom_classes: Vec<UiClass>,
    pub saved: Vec<SavedTimetable>,
    pub skipped: usize,
}

fn valid_classes(classes: Vec<UiClass>) -> (Vec<UiClass>, usize) {
    let total = classes.len();
    let kept: Vec<UiClass> = classes.into_iter().filter(UiClass::is_valid).collect();
    let skipped = total - kept.len();
    (kept, skipped)
}

/// Read the saved timetable. A missing file is an empty timetable; a file that
/// does not parse is reported so the caller can say it was ignored instead of
/// silently discarding it. Individual unusable rows are dropped and counted.
pub fn read_timetable(directory: &str) -> Result<LoadedTimetable, String> {
    if directory == "<unavailable>" {
        return Ok(LoadedTimetable::default());
    }
    let path = Path::new(directory).join(TIMETABLE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LoadedTimetable::default());
        }
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    let file: RawTimetableFile = serde_json::from_str(&text)
        .map_err(|err| format!("{} is not valid timetable JSON: {err}", path.display()))?;
    let (custom_classes, mut skipped) = valid_classes(file.custom_classes);
    let mut saved: Vec<SavedTimetable> = file
        .saved
        .into_iter()
        .map(|mut saved| {
            let (classes, dropped) = valid_classes(saved.classes);
            skipped += dropped;
            let owner = saved.owner.trim();
            saved.owner = if owner.is_empty() {
                TIMETABLE_OWNER_FALLBACK.to_owned()
            } else {
                owner.to_owned()
            };
            saved.classes = classes;
            saved
        })
        .collect();
    if let Some(mut imported) = file.imported {
        let (classes, dropped) = valid_classes(imported.classes);
        skipped += dropped;
        let owner = imported.owner.trim();
        imported.owner = if owner.is_empty() {
            TIMETABLE_OWNER_FALLBACK.to_owned()
        } else {
            owner.to_owned()
        };
        let already_saved = saved
            .iter()
            .any(|entry| entry.owner.eq_ignore_ascii_case(&imported.owner));
        if !already_saved && !classes.is_empty() {
            let mut number = saved.len() + 1;
            let id = loop {
                let candidate = format!("saved-{number}");
                if !saved.iter().any(|entry| entry.id == candidate) {
                    break candidate;
                }
                number += 1;
            };
            saved.push(SavedTimetable {
                id,
                owner: imported.owner,
                classes,
                saved_at: String::new(),
            });
        }
    }
    Ok(LoadedTimetable {
        custom_classes,
        saved,
        skipped,
    })
}

/// Persist the timetable through the staged private-file path. A staging
/// failure leaves the previously saved timetable in place.
pub fn write_timetable(directory: &str, file: &TimetableFile) -> Result<(), String> {
    if directory == "<unavailable>" {
        return Err("app storage directory is unavailable".to_owned());
    }
    let text = serde_json::to_string_pretty(file)
        .map_err(|err| format!("cannot encode timetable: {err}"))?;
    write_private_file(&Path::new(directory).join(TIMETABLE_FILE), text.as_bytes())
        .map_err(|err| format!("cannot write timetable: {err}"))
}

/// One locally learned check-in result. `at` is Unix seconds, so the Home
/// hero can stop showing the result 30 minutes after it was learned. The
/// local occurrence date is part of the identity: a server class key repeats
/// every week, and a mark for one occurrence must not colour a later one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttendanceMarkRecord {
    pub key: String,
    /// Local class date (`YYYY-MM-DD`); empty on pre-occurrence records.
    pub date: String,
    pub start: String,
    pub end: String,
    pub kind: AttendanceRowKind,
    pub at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct AttendanceMarksFile {
    marks: Vec<AttendanceMarkRecord>,
}

/// Read a profile's locally learned check-in results. A missing or corrupt
/// file is simply empty: the next scan records the status again.
pub fn read_attendance_marks(directory: &str) -> Vec<AttendanceMarkRecord> {
    if directory == "<unavailable>" {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(Path::new(directory).join(ATTENDANCE_MARKS_FILE)) else {
        return Vec::new();
    };
    let Ok(file) = serde_json::from_str::<AttendanceMarksFile>(&text) else {
        return Vec::new();
    };
    file.marks
        .into_iter()
        .filter(|mark| !mark.key.trim().is_empty() && mark.at > 0 && !mark.date.trim().is_empty())
        .collect()
}

pub fn write_attendance_marks(
    directory: &str,
    marks: &[AttendanceMarkRecord],
) -> Result<(), String> {
    if directory == "<unavailable>" {
        return Err("app storage directory is unavailable".to_owned());
    }
    let file = AttendanceMarksFile {
        marks: marks.to_vec(),
    };
    let text = serde_json::to_string(&file)
        .map_err(|err| format!("cannot encode check-in marks: {err}"))?;
    write_private_file(
        &Path::new(directory).join(ATTENDANCE_MARKS_FILE),
        text.as_bytes(),
    )
    .map_err(|err| format!("cannot write check-in marks: {err}"))
}

/// Drop a profile's cached check-in marks on an explicit sign-out.
pub fn remove_attendance_marks(directory: &str) {
    if directory == "<unavailable>" {
        return;
    }
    let _ = std::fs::remove_file(Path::new(directory).join(ATTENDANCE_MARKS_FILE));
}

/// Read the persisted preferences. A missing file is the default (diagnostics
/// off, system theme); a corrupt file is reported so the caller can log it and
/// continue with defaults instead of refusing to start.
pub fn read_settings(directory: &str) -> Result<SettingsFile, String> {
    if directory == "<unavailable>" {
        return Ok(SettingsFile::default());
    }
    let path = Path::new(directory).join(SETTINGS_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SettingsFile::default());
        }
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| format!("{} is not valid settings JSON: {err}", path.display()))?;
    let legacy_hardware = value.get("webview_rendering").is_none()
        && value
            .get("webview_hardware")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    let mut settings: SettingsFile = serde_json::from_value(value)
        .map_err(|err| format!("{} is not valid settings JSON: {err}", path.display()))?;
    // The old boolean toggle only recorded an explicit hardware opt-in; its
    // `false` was the software default, which now becomes Auto.
    if legacy_hardware {
        settings.webview_rendering = WebViewRendering::Hardware;
    }
    Ok(settings)
}

/// Preferences loaded for startup, with user-safe diagnostics for recoverable
/// read/write failures. Startup continues with defaults just as it does for a
/// missing settings file.
pub(crate) struct LoadedSettings {
    pub settings: SettingsFile,
    pub diagnostics: Vec<String>,
}

/// Load preferences and own the one-time System-theme migration. Keeping the
/// migration beside the persisted marker prevents app startup from having to
/// interpret the settings file's compatibility fields.
pub(crate) fn load_settings(directory: &str) -> LoadedSettings {
    let mut diagnostics = Vec::new();
    let mut settings = match read_settings(directory) {
        Ok(settings) => settings,
        Err(err) => {
            diagnostics.push(format!(
                "Saved settings could not be read; using defaults: {err}"
            ));
            SettingsFile::default()
        }
    };
    let mut migrated = false;
    // Existing dark/light profiles predate the system-theme fix. Move them
    // to System once; a later explicit choice is preserved by the marker.
    if !settings.theme_migrated_to_system {
        settings.theme = ThemeChoice::System;
        settings.theme_migrated_to_system = true;
        migrated = true;
    }
    // Older builds wrote `direct_saml_refresh: false` as their default, so
    // serde's default never applies to them. Turn it on once.
    if !settings.direct_saml_migrated {
        settings.direct_saml_refresh = true;
        settings.direct_saml_migrated = true;
        migrated = true;
    }
    if migrated {
        if let Err(err) = write_settings(directory, &settings) {
            diagnostics.push(format!("Settings could not be saved: {err}"));
        }
    }
    LoadedSettings {
        settings,
        diagnostics,
    }
}

pub fn write_settings(directory: &str, settings: &SettingsFile) -> Result<(), String> {
    if directory == "<unavailable>" {
        return Err("app storage directory is unavailable".to_owned());
    }
    let text = serde_json::to_string_pretty(settings)
        .map_err(|err| format!("cannot encode settings: {err}"))?;
    write_private_file(&Path::new(directory).join(SETTINGS_FILE), text.as_bytes())
        .map_err(|err| format!("cannot write settings: {err}"))
}

pub struct Storage {
    /// The SQL store handle is kept open for the lifetime of the app.
    #[allow(dead_code)]
    pub store: Option<Store>,
    pub path: String,
    pub error: Option<String>,
    pub directory: String,
}

fn desktop_data_dir() -> Result<PathBuf, String> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(xdg).join("apprewrite"));
    }
    // Windows desktop builds have no HOME; LOCALAPPDATA is the per-user,
    // non-roaming application-data directory.
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(local).join("apprewrite"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("apprewrite"));
    }
    #[cfg(windows)]
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(profile)
            .join(".local")
            .join("share")
            .join("apprewrite"));
    }
    Err("No home directory is set; cannot locate the application data directory.".to_owned())
}

fn create_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

pub fn open(android_data_dir: Option<PathBuf>) -> Storage {
    // An explicit directory always wins: Android receives it from
    // NativeActivity, and tests use it to keep real user data untouched.
    let dir = match android_data_dir {
        Some(path) => path,
        None if cfg!(any(target_os = "android", target_os = "ios")) => {
            return Storage {
                store: None,
                path: "<unavailable>".into(),
                directory: "<unavailable>".into(),
                error: Some("Mobile internal data path was not reported by the platform".into()),
            };
        }
        None => match desktop_data_dir() {
            Ok(p) => p,
            Err(e) => {
                return Storage {
                    store: None,
                    path: "<unavailable>".into(),
                    directory: "<unavailable>".into(),
                    error: Some(e),
                };
            }
        },
    };

    let directory = dir.display().to_string();
    if let Err(e) = create_dir(&dir) {
        return Storage {
            store: None,
            path: dir.join(DB_FILE_NAME).display().to_string(),
            directory,
            error: Some(e),
        };
    }
    let file = dir.join(DB_FILE_NAME);
    match Store::open(&file, None) {
        Ok(store) => Storage {
            store: Some(store),
            path: file.display().to_string(),
            directory,
            error: None,
        },
        Err(e) => Storage {
            store: None,
            path: file.display().to_string(),
            directory,
            error: Some(format!("store open failed: {e}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_dir_has_no_tmp_or_cwd() {
        let dir = desktop_data_dir().expect("HOME should be set in the test environment");
        let s = dir.to_string_lossy();
        assert!(!s.starts_with("/tmp"));
        assert!(s.contains("apprewrite"));
    }

    #[test]
    fn barcode_cache_round_trips_and_is_private_on_unix() {
        let dir = temp_dir("barcode");
        let directory = dir.display().to_string();
        let bytes = b"\x89PNG\r\n\x1a\ncached";
        write_barcode(&directory, bytes);
        write_barcode_owner(&directory, "S123456");
        assert_eq!(read_barcode(&directory).as_deref(), Some(bytes.as_slice()));
        assert_eq!(read_barcode_owner(&directory).as_deref(), Some("S123456"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            for file in [BARCODE_FILE, BARCODE_OWNER_FILE] {
                let mode = std::fs::metadata(dir.join(file))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600, "{file}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_splash_round_trips_and_is_removable() {
        let dir = temp_dir("splash-gif");
        let directory = dir.display().to_string();
        let bytes = b"GIF89a custom splash";
        write_private_file(&dir.join(SPLASH_GIF_FILE), bytes).unwrap();
        assert_eq!(
            read_splash_gif(&directory).as_deref(),
            Some(bytes.as_slice())
        );
        remove_splash_gif(&directory);
        assert!(read_splash_gif(&directory).is_none());
        // Removing an already-absent splash is not an error.
        remove_splash_gif(&directory);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_the_barcode_clears_the_cached_file_and_owner() {
        let dir = temp_dir("barcode-remove");
        let directory = dir.display().to_string();
        write_barcode(&directory, b"\x89PNG\r\n\x1a\ncached");
        write_barcode_owner(&directory, "S123456");
        assert!(read_barcode(&directory).is_some());
        assert!(read_barcode_owner(&directory).is_some());
        remove_barcode(&directory);
        assert!(read_barcode(&directory).is_none());
        assert!(read_barcode_owner(&directory).is_none());
        // Removing an already-absent cache is not an error.
        remove_barcode(&directory);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn barcode_owner_removal_is_isolated_from_the_png() {
        let dir = temp_dir("barcode-owner-remove");
        let directory = dir.display().to_string();
        write_barcode(&directory, b"\x89PNG\r\n\x1a\ncached");
        write_barcode_owner(&directory, "S123456");
        remove_barcode_owner(&directory);
        assert!(read_barcode(&directory).is_some());
        assert!(read_barcode_owner(&directory).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn interrupted(file: &mut std::fs::File) -> std::io::Result<()> {
        file.write_all(b"{\"partial\":")?;
        Err(std::io::Error::other("simulated interrupted write"))
    }

    #[test]
    fn successful_private_write_replaces_the_file_and_leaves_no_temp() {
        let dir = temp_dir("atomic-success");
        let path = dir.join(TIMETABLE_FILE);
        write_private_file(&path, b"first version").unwrap();
        write_private_file(&path, b"short").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
        assert_eq!(
            file_names(&dir),
            vec![TIMETABLE_FILE.to_owned()],
            "only the destination remains"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_staging_write_keeps_the_previous_file_and_removes_the_temp() {
        let dir = temp_dir("atomic-interrupted");
        let path = dir.join(SETTINGS_FILE);
        write_private_file(&path, b"previous settings").unwrap();
        let error = write_private_file_with(&path, interrupted).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert_eq!(std::fs::read(&path).unwrap(), b"previous settings");
        assert_eq!(
            file_names(&dir),
            vec![SETTINGS_FILE.to_owned()],
            "the staged temp file is removed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_first_write_leaves_no_destination_or_temp() {
        let dir = temp_dir("atomic-first-failure");
        let path = dir.join(SETTINGS_FILE);
        write_private_file_with(&path, interrupted).unwrap_err();
        assert!(!path.exists());
        assert!(file_names(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_replace_removes_the_staged_temp_file() {
        let dir = temp_dir("atomic-replace-failure");
        let destination = dir.join(TIMETABLE_FILE);
        // Renaming a file over a directory fails, exercising the post-staging
        // error path rather than a failed write.
        std::fs::create_dir(&destination).unwrap();
        write_private_file(&destination, b"data").unwrap_err();
        assert_eq!(
            file_names(&dir),
            vec![TIMETABLE_FILE.to_owned()],
            "the staged temp file is removed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rewrite_preserves_a_tightened_destination_mode() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("atomic-mode-preserved");
        let path = dir.join(SETTINGS_FILE);
        write_private_file(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        write_private_file(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o400, "a tightened file stays tightened");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rewrite_never_grants_group_or_other_access() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("atomic-mode-private");
        let path = dir.join(SETTINGS_FILE);
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private_file(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "group and other access is stripped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_settings_write_keeps_the_previous_settings() {
        let dir = temp_dir("settings-interrupted");
        let directory = dir.display().to_string();
        let previous = SettingsFile {
            show_diagnostics: true,
            show_oal: true,
            webview_rendering: WebViewRendering::Hardware,
            direct_saml_refresh: false,
            direct_saml_migrated: true,
            show_barcode_home: true,
            show_barcode_more: false,
            splash_scale: 80,
            splash_zoom: 120,
            splash_pan_x: 15,
            splash_pan_y: -20,
            splash_preview_visible: true,
            qr_enhanced_detection: false,
            experimental_speedup_cam: false,
            experimental_camera_decode_speedup: false,
            theme_migrated_to_system: true,
            theme: ThemeChoice::Dark,
            color_theme: "classic".to_owned(),
            last_update_check: 0,
            access_migrated: false,
        };
        write_settings(&directory, &previous).unwrap();
        write_private_file_with(&dir.join(SETTINGS_FILE), interrupted).unwrap_err();
        assert_eq!(read_settings(&directory).unwrap(), previous);
        assert_eq!(file_names(&dir), vec![SETTINGS_FILE.to_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_timetable_write_keeps_custom_and_saved_timetables() {
        let dir = temp_dir("timetable-interrupted");
        let directory = dir.display().to_string();
        let previous = TimetableFile {
            custom_classes: vec![class("custom-1", "Industrial Automation")],
            saved: vec![SavedTimetable {
                id: "saved-1".to_owned(),
                owner: "Other Student".to_owned(),
                classes: vec![class("saved-1", "Cyber Ops")],
                saved_at: "2026-11-25T00:00:00Z".to_owned(),
            }],
        };
        write_timetable(&directory, &previous).unwrap();
        write_private_file_with(&dir.join(TIMETABLE_FILE), interrupted).unwrap_err();
        let loaded = read_timetable(&directory).unwrap();
        assert_eq!(loaded.custom_classes, previous.custom_classes);
        assert_eq!(loaded.saved, previous.saved);
        assert_eq!(file_names(&dir), vec![TIMETABLE_FILE.to_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn class(key: &str, subject: &str) -> UiClass {
        UiClass {
            key: key.to_owned(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            subject: subject.to_owned(),
            location: "BLK 1".to_owned(),
            start: "09:00".to_owned(),
            end: "10:00".to_owned(),
            kind: apprewrite_api::model::ClassKind::Custom,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: false,
        }
    }

    #[test]
    fn timetable_round_trips_and_is_private_on_unix() {
        let dir = temp_dir("timetable");
        let directory = dir.display().to_string();
        let file = TimetableFile {
            custom_classes: vec![class("custom-1", "Industrial Automation")],
            saved: vec![SavedTimetable {
                id: "saved-1".to_owned(),
                owner: "Other Student".to_owned(),
                classes: vec![class("saved-1", "Cyber Gov, Risk & Comp")],
                saved_at: "2026-11-25T00:00:00Z".to_owned(),
            }],
        };
        write_timetable(&directory, &file).unwrap();
        let loaded = read_timetable(&directory).unwrap();
        assert_eq!(loaded.custom_classes, file.custom_classes);
        assert_eq!(loaded.saved, file.saved);
        assert_eq!(loaded.skipped, 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.join(TIMETABLE_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_imported_timetable_migrates_into_the_saved_library() {
        let dir = temp_dir("timetable-migrate");
        let directory = dir.display().to_string();
        let raw = serde_json::json!({
            "custom_classes": [class("custom-1", "Digital Forensics")],
            "imported": {
                "owner": "Other Student",
                "classes": [class("old-1", "Cyber Ops")],
            }
        });
        std::fs::write(
            dir.join(TIMETABLE_FILE),
            serde_json::to_string_pretty(&raw).unwrap(),
        )
        .unwrap();
        let loaded = read_timetable(&directory).unwrap();
        assert_eq!(loaded.custom_classes.len(), 1);
        assert_eq!(loaded.saved.len(), 1);
        assert_eq!(loaded.saved[0].owner, "Other Student");
        assert_eq!(loaded.saved[0].classes.len(), 1);
        assert!(loaded.saved[0].saved_at.is_empty());
        assert_eq!(loaded.skipped, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_timetable_is_empty_and_corrupt_data_is_reported() {
        let dir = temp_dir("timetable-corrupt");
        let directory = dir.display().to_string();
        let loaded = read_timetable(&directory).unwrap();
        assert_eq!(loaded, LoadedTimetable::default());

        std::fs::write(dir.join(TIMETABLE_FILE), "{ not json").unwrap();
        let error = read_timetable(&directory).unwrap_err();
        assert!(error.contains("not valid timetable JSON"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unusable_saved_classes_are_dropped_and_counted() {
        let dir = temp_dir("timetable-invalid");
        let directory = dir.display().to_string();
        let mut bad = class("bad", "");
        bad.start = "9:00".to_owned();
        let file = TimetableFile {
            custom_classes: vec![class("good", "Digital Forensics"), bad],
            saved: vec![SavedTimetable {
                id: "saved-1".to_owned(),
                owner: "  ".to_owned(),
                classes: vec![class("saved-good", "Cyber Ops")],
                saved_at: "2026-11-25T00:00:00Z".to_owned(),
            }],
        };
        write_timetable(&directory, &file).unwrap();
        let loaded = read_timetable(&directory).unwrap();
        assert_eq!(loaded.custom_classes.len(), 1);
        assert_eq!(loaded.custom_classes[0].key, "good");
        assert_eq!(loaded.skipped, 1);
        let saved = &loaded.saved[0];
        assert_eq!(saved.owner, TIMETABLE_OWNER_FALLBACK);
        assert_eq!(saved.classes.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_default_to_diagnostics_off_and_round_trip_privately() {
        let dir = temp_dir("settings");
        let directory = dir.display().to_string();
        let missing = read_settings(&directory).unwrap();
        assert_eq!(missing, SettingsFile::default());
        assert!(!missing.show_diagnostics);
        assert!(!missing.show_oal, "OAL rows are hidden by default");
        assert!(
            missing.direct_saml_refresh,
            "direct SAML refresh is on by default"
        );
        assert_eq!(
            missing.webview_rendering,
            WebViewRendering::Auto,
            "sign-in rendering defaults to Auto"
        );
        assert_eq!(missing.theme, ThemeChoice::System);
        assert!(
            missing.show_barcode_home && missing.show_barcode_more,
            "the barcode is shown in both places until the student hides one"
        );
        assert_eq!(missing.splash_scale, 100);
        assert_eq!(missing.splash_zoom, 100);
        assert_eq!((missing.splash_pan_x, missing.splash_pan_y), (0, 0));
        assert!(
            !missing.splash_preview_visible,
            "the animation preview starts hidden"
        );
        assert_eq!(missing.color_theme, "classic");
        let old = serde_json::from_str::<SettingsFile>(r#"{"show_diagnostics":true}"#).unwrap();
        assert!(
            !old.show_oal,
            "settings files without an OAL choice follow the new default"
        );
        assert_eq!(old.webview_rendering, WebViewRendering::Auto);
        assert!(
            old.direct_saml_refresh,
            "a settings file without the field gets the direct SAML default"
        );
        let explicit =
            serde_json::from_str::<SettingsFile>(r#"{"direct_saml_refresh":false}"#).unwrap();
        assert!(
            !explicit.direct_saml_refresh && !explicit.direct_saml_migrated,
            "the raw file keeps the old false until load_settings migrates it"
        );
        assert_eq!(
            old.theme,
            ThemeChoice::System,
            "a settings file without a theme choice follows the system"
        );

        let settings = SettingsFile {
            show_diagnostics: true,
            show_oal: false,
            webview_rendering: WebViewRendering::Software,
            direct_saml_refresh: true,
            direct_saml_migrated: true,
            show_barcode_home: false,
            show_barcode_more: true,
            splash_scale: 65,
            splash_zoom: 100,
            splash_pan_x: 0,
            splash_pan_y: 0,
            splash_preview_visible: false,
            qr_enhanced_detection: true,
            experimental_speedup_cam: true,
            experimental_camera_decode_speedup: false,
            theme_migrated_to_system: true,
            theme: ThemeChoice::Dark,
            color_theme: "royal_regalia".to_owned(),
            last_update_check: 0,
            access_migrated: false,
        };
        write_settings(&directory, &settings).unwrap();
        assert_eq!(read_settings(&directory).unwrap(), settings);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.join(SETTINGS_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_webview_hardware_flag_migrates_to_rendering_mode() {
        let dir = temp_dir("settings-legacy-webview");
        let directory = dir.display().to_string();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SETTINGS_FILE);
        std::fs::write(&path, r#"{"webview_hardware":true}"#).unwrap();
        assert_eq!(
            read_settings(&directory).unwrap().webview_rendering,
            WebViewRendering::Hardware
        );
        std::fs::write(&path, r#"{"webview_hardware":false}"#).unwrap();
        assert_eq!(
            read_settings(&directory).unwrap().webview_rendering,
            WebViewRendering::Auto
        );
        std::fs::write(
            &path,
            r#"{"webview_hardware":true,"webview_rendering":"Software"}"#,
        )
        .unwrap();
        assert_eq!(
            read_settings(&directory).unwrap().webview_rendering,
            WebViewRendering::Software
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_direct_saml_off_is_turned_on_once() {
        let dir = temp_dir("direct-saml-migration");
        let directory = dir.display().to_string();
        std::fs::create_dir_all(&dir).unwrap();
        // What older builds wrote: an explicit false and no marker.
        std::fs::write(
            dir.join(SETTINGS_FILE),
            r#"{"direct_saml_refresh":false,"theme_migrated_to_system":true}"#,
        )
        .unwrap();
        let loaded = load_settings(&directory);
        assert!(loaded.settings.direct_saml_refresh);
        assert!(loaded.settings.direct_saml_migrated);
        let persisted = read_settings(&directory).unwrap();
        assert!(persisted.direct_saml_refresh && persisted.direct_saml_migrated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_direct_saml_off_chosen_after_migration_is_kept() {
        let dir = temp_dir("direct-saml-choice");
        let directory = dir.display().to_string();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(SETTINGS_FILE),
            r#"{"direct_saml_refresh":false,"direct_saml_migrated":true,"theme_migrated_to_system":true}"#,
        )
        .unwrap();
        assert!(!load_settings(&directory).settings.direct_saml_refresh);
        assert!(
            !load_settings(&directory).settings.direct_saml_refresh,
            "and on every later launch"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_theme_choice_migrates_to_system_once() {
        let dir = temp_dir("theme-system-migration");
        write_settings(
            &dir.display().to_string(),
            &SettingsFile {
                show_diagnostics: false,
                show_oal: true,
                webview_rendering: WebViewRendering::Auto,
                direct_saml_refresh: false,
                direct_saml_migrated: true,
                show_barcode_home: true,
                show_barcode_more: true,
                splash_scale: 100,
                splash_zoom: 100,
                splash_pan_x: 0,
                splash_pan_y: 0,
                splash_preview_visible: false,
                qr_enhanced_detection: false,
                experimental_speedup_cam: false,
                experimental_camera_decode_speedup: false,
                theme_migrated_to_system: false,
                theme: ThemeChoice::Dark,
                color_theme: "classic".to_owned(),
                last_update_check: 0,
                access_migrated: false,
            },
        )
        .unwrap();

        let mut state = crate::state::AppState::new_with_worker(
            Some(dir.clone()),
            crate::live::Worker::new_recording(),
        );
        assert_eq!(state.theme_choice(), ThemeChoice::System);
        assert!(state.theme_migrated_to_system());

        // A choice made after the migration is preserved on the next launch.
        state.set_theme(ThemeChoice::Dark);
        let reloaded = crate::state::AppState::new_with_worker(
            Some(dir.clone()),
            crate::live::Worker::new_recording(),
        );
        assert_eq!(reloaded.theme_choice(), ThemeChoice::Dark);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_settings_are_reported() {
        let dir = temp_dir("settings-corrupt");
        let directory = dir.display().to_string();
        std::fs::write(dir.join(SETTINGS_FILE), "{ not json").unwrap();
        let error = read_settings(&directory).unwrap_err();
        assert!(error.contains("not valid settings JSON"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
