//! Central UI state shared by all screens.

mod accounts;
mod attendance;
mod home_status;
mod linked;
mod mc;

use attendance::{AttendanceState, PendingScan};
use home_status::{HOME_STATUS_LABEL_PREFIX, StatusBoard};
pub use mc::McState;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use chrono::{Datelike, Local, NaiveDate, SecondsFormat};
use serde_json::{Map, Value, json};

use apprewrite_core::model::{QuickPollAnswer, QuickPollQuestionList, QuickPollResponse};

use crate::live::{
    ADOPT_WEB_SESSION_LABEL, LOGIN_URL_LABEL, LiveError, RawKind, ReplyPayload,
    SESSION_HEALTH_LABEL, SIGN_OUT_LABEL, SSO_BEGIN_LABEL, SSO_FINISH_LABEL, SsoOp, SsoReply,
    TypedOp, TypedValue, Worker,
};
use crate::storage::{self, Storage};
use apprewrite_api::Screen;
use apprewrite_api::model::{
    ClassKind, ClassTeacher, SavedTimetable, ThemeChoice, TimetableTests, UiClass, UiExamResult,
    WebViewRendering, clock_minutes, valid_block, valid_unit,
};
use apprewrite_api::view::{ClassDetailsState, DataView, ViewData};

/// Shown in the Home greeting when the WebView could not read the dashboard
/// name. The core's no-name placeholder is not a display name and must never
/// reach the UI.
const WEB_SESSION_NAME_FALLBACK: &str = "Signed in";

fn real_name(name: &str) -> Option<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(WEB_SESSION_NAME_FALLBACK) {
        None
    } else {
        Some(trimmed)
    }
}

/// UI watchdog, slightly longer than core's per-request budget. It guarantees
/// the Home screen recovers even if a lower layer never produces a reply.
const REPLY_WATCHDOG_SLACK: Duration = Duration::from_secs(5);

/// Labels of the one-shot autoload calls, shared by the dispatchers and the
/// failure path that re-arms their guards.
const CARD_INFO_LABEL: &str = "Card info";
const HOME_REFRESH_LABEL: &str = "Home refresh";
const TIMETABLE_SCHEDULE_LABEL: &str = "Timetable schedule";
const OAL_CLASSES_LABEL: &str = "OAL classes";
const MODULE_LIST_LABEL: &str = "Module list";
const EXAM_RESULTS_LABEL: &str = "Exam results";
const BALANCE_LABEL: &str = "Balance";
const NOTIFICATION_PAGE_LABEL: &str = "Notification page";
const MODULE_ATTENDANCE_LABEL_PREFIX: &str = "Module attendance ";

#[derive(Debug, Clone)]
struct PendingCall {
    label: String,
    started: Instant,
    /// Recovery watchdog for this call: the core request budget plus slack.
    budget: Duration,
    /// Set for MC work so a watchdog expiry clears the screen-local state
    /// instead of touching the shared error banner.
    mc: bool,
    /// Set for the class-details teacher list so its failure stays inline in
    /// the open sheet instead of raising a global banner.
    class_details_key: Option<String>,
    /// Set for the Timetable CT/Exam read so its spinner, error and retry stay
    /// inside the panel instead of the global status/banner.
    timetable_tests: bool,
    /// Set for the independent OAL read; its failure is logged quietly so the
    /// normal week board is never disturbed.
    oal_classes: bool,
}

/// The current live session details. There is no user-facing access-mode
/// toggle: signing in is the only gate.
#[derive(Clone)]
pub struct Session {
    pub base_url: String,
    pub cookie: String,
    pub csrf: String,
    /// Live network is always available in this app; retained as a defensive
    /// guard for tests and lower layers, never as a user-facing toggle.
    pub live_enabled: bool,
    pub logged_in: bool,
    pub user_name: String,
    pub role: String,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            base_url: apprewrite_core::PRODUCTION_BASE.to_owned(),
            cookie: String::new(),
            csrf: String::new(),
            live_enabled: true,
            logged_in: false,
            user_name: String::new(),
            role: String::new(),
        }
    }
}

/// The cookie header and CSRF token are credentials: never printed.
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::accounts::redacted;
        f.debug_struct("Session")
            .field("base_url", &self.base_url)
            .field("cookie", &redacted(&self.cookie))
            .field("csrf", &redacted(&self.csrf))
            .field("live_enabled", &self.live_enabled)
            .field("logged_in", &self.logged_in)
            .field("user_name", &self.user_name)
            .field("role", &self.role)
            .finish()
    }
}

#[derive(Default)]
pub struct LoginState {
    pub cookie_input: String,
    pub csrf_input: String,
    /// Full SSO URI or bare query, for the manual/verification fallback.
    pub callback_input: String,
    pub show_cookie: bool,
    pub message: String,
}

impl std::fmt::Debug for LoginState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::accounts::redacted;
        f.debug_struct("LoginState")
            .field("cookie_input", &redacted(&self.cookie_input))
            .field("csrf_input", &redacted(&self.csrf_input))
            .field("callback_input", &redacted(&self.callback_input))
            .field("show_cookie", &self.show_cookie)
            .field("message", &self.message)
            .finish()
    }
}

/// Marker written into and accepted from timetable exports.
pub const TIMETABLE_FORMAT: &str = "npgo.timetable";
pub const TIMETABLE_VERSION: u32 = 1;

/// Smallest Attendance splash size, as a percent of its fitted size.
pub const SPLASH_SCALE_MIN: u8 = 30;
/// Largest Attendance splash size, as a percent of its fitted size. The
/// painter keeps the card inside the visible splash area.
pub const SPLASH_SCALE_MAX: u8 = 250;
/// Smallest in-frame magnification for a custom splash picture.
pub const SPLASH_ZOOM_MIN: u8 = 100;
/// Largest in-frame magnification for a custom splash picture; larger values
/// crop into the picture while panning keeps the wanted part in view.
pub const SPLASH_ZOOM_MAX: u8 = 250;

/// Start (Monday 00:00) and exclusive end (the following Saturday) of the
/// Monday–Friday week containing `today`.
fn week_bounds(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let monday = today - chrono::Duration::days(i64::from(today.weekday().num_days_from_monday()));
    (monday, monday + chrono::Duration::days(5))
}

/// Stable library id that never collides with an existing entry.
fn next_saved_id(entries: &[SavedTimetable]) -> String {
    let mut number = 1;
    loop {
        let id = format!("saved-{number}");
        if !entries.iter().any(|entry| entry.id == id) {
            return id;
        }
        number += 1;
    }
}

/// Editable fields for the "Add class" modal. Times stay as text so a
/// half-typed value is never interpreted as a class. `weekday` is `0 = Monday`
/// through `4 = Friday`; it anchors the class in the current week and the row
/// repeats every week.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddClassForm {
    pub subject: String,
    pub weekday: Option<u8>,
    /// `HH:MM`.
    pub start: String,
    /// `HH:MM`.
    pub end: String,
    /// Block number, digits only (1–3 digits).
    pub blk: String,
    /// Unit, strict `NN-NN` (`04-02`).
    pub unit: String,
}

fn default_weekday(today: NaiveDate) -> u8 {
    let weekday = today.weekday().num_days_from_monday();
    if weekday < 5 { weekday as u8 } else { 0 }
}

impl Default for AddClassForm {
    fn default() -> Self {
        Self {
            subject: String::new(),
            weekday: Some(default_weekday(Local::now().date_naive())),
            start: "09:00".to_owned(),
            end: "10:00".to_owned(),
            blk: String::new(),
            unit: String::new(),
        }
    }
}

impl AddClassForm {
    /// Validate the form into the class fields. The error names the field the
    /// user must fix and is shown inline in the modal.
    fn validated(&self) -> Result<(NaiveDate, String, String, String, String), String> {
        self.validated_at(Local::now().date_naive())
    }

    fn validated_at(
        &self,
        today: NaiveDate,
    ) -> Result<(NaiveDate, String, String, String, String), String> {
        let subject = self.subject.trim();
        if subject.is_empty() {
            return Err("Enter a subject.".to_owned());
        }
        let weekday = self
            .weekday
            .ok_or_else(|| "Choose a weekday (Mon–Fri).".to_owned())?;
        if weekday > 4 {
            return Err("Choose a weekday (Mon–Fri).".to_owned());
        }
        let date =
            apprewrite_api::model::monday_of(today) + chrono::Duration::days(i64::from(weekday));
        let start = self.start.trim();
        let end = self.end.trim();
        let start_minutes =
            clock_minutes(start).ok_or_else(|| "Start must be HH:MM.".to_owned())?;
        let end_minutes = clock_minutes(end).ok_or_else(|| "End must be HH:MM.".to_owned())?;
        if end_minutes <= start_minutes {
            return Err("End must be after start.".to_owned());
        }
        let blk = self.blk.trim();
        if !valid_block(blk) {
            return Err("Blk must be 1–3 digits.".to_owned());
        }
        let unit = self.unit.trim();
        if !valid_unit(unit) {
            return Err("# must be NN-NN, e.g. 04-02.".to_owned());
        }
        Ok((
            date,
            subject.to_owned(),
            start.to_owned(),
            end.to_owned(),
            format!("BLK {blk} # {unit}"),
        ))
    }
}

/// Duration and outcome of the last completed automatic session refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshTiming {
    /// True when the WebView session was adopted; false when the refresh
    /// ended without a verdict on the session.
    pub succeeded: bool,
    pub took: Duration,
}

impl RefreshTiming {
    pub fn label(&self) -> &'static str {
        if self.succeeded {
            "session adopted"
        } else {
            "no verdict"
        }
    }

    pub fn secs(&self) -> f32 {
        self.took.as_secs_f32()
    }
}

/// Launch-time session restoration and the automatic refresh budget.
/// `refresh_attempted` re-arms only on a healthy roles reply or session entry
/// outside a refresh; cookie adoption alone does not, so a rejected refresh is
/// inconclusive and retried after the backoff.
#[derive(Debug, Default)]
pub struct AutoLoginState {
    pub enabled: bool,
    pub attempted: bool,
    pub refresh_attempted: bool,
    /// The live session came from an automatic refresh and no healthy roles
    /// reply has confirmed it yet.
    pub refresh_unconfirmed: bool,
    pub restoring: bool,
    pub refreshing: bool,
    /// Bounded cold-start window in which the Android WebView jar may still be
    /// unreadable. The one launch attempt is only consumed after this expires.
    pub warmup_started: Option<Instant>,
    pub warmup_last_probe: Option<Instant>,
    /// Last name-only reason logged during warm-up, to avoid repeating it.
    pub warmup_note: String,
    /// Cookie-jar read in flight off the frame thread. The launch attempt waits
    /// for the result; a cold WebView jar can take seconds to become readable.
    probe: Option<apprewrite_platform::WebSessionProbe>,
    /// When the current automatic refresh started; bounds a refresh whose
    /// platform side never reports back.
    pub refresh_started: Option<Instant>,
    /// URL handed to the headless WebView by the current or last refresh: the
    /// minted SAML entry URL, or the NPGo site root on a fallback.
    pub refresh_url: Option<String>,
    /// Outstanding SAML entry-URL mint. The id doubles as the generation: a
    /// reply that does not match was superseded, cancelled or signed out.
    mint_id: Option<u64>,
    /// When the mint was dispatched; bounds it at `AUTO_REFRESH_MINT_DEADLINE`.
    mint_started: Option<Instant>,
    /// A refresh that ended without a verdict on the session (cancelled,
    /// timed out, could not open) may be retried after this instant.
    pub refresh_retry_after: Option<Instant>,
    /// Launch may refresh in the background when the jar has no session
    /// (Android only; set from the platform at startup).
    pub launch_refresh: bool,
    /// Consecutive refreshes that ended without a verdict; sets the backoff.
    pub refresh_failures: u32,
    /// Outcome and end-to-end duration of the last completed refresh, for the
    /// Diagnostics timing display.
    pub last_refresh: Option<RefreshTiming>,
}

/// Longest an automatic refresh may stay pending. Java bounds the headless
/// attempt and its silent-window fallback at 30 s each.
const AUTO_REFRESH_WATCHDOG: Duration = Duration::from_secs(75);
/// Backoff before an inconclusive refresh is tried again; the last step
/// repeats. A due session health check performs the retry.
const AUTO_REFRESH_BACKOFF: [Duration; 4] = [
    Duration::from_secs(15),
    Duration::from_secs(45),
    Duration::from_secs(120),
    Duration::from_secs(300),
];
/// A refreshed session is confirmed by a roles check this soon after entry.
const AUTO_REFRESH_CONFIRM: Duration = Duration::from_secs(5);
/// Longest the experimental direct-SAML refresh waits for its entry URL; well
/// inside the WebView's own bounds, so a failed mint falls back to the NPGo page.
const AUTO_REFRESH_MINT_DEADLINE: Duration = Duration::from_secs(5);

/// Bounded retry window for a cold-start WebView jar. Two seconds covers the
/// first frames without making launch wait when no session exists.
const AUTO_LOGIN_WARMUP: Duration = Duration::from_secs(2);
/// A jar that cannot be read at all (no platform handle, or a transient JNI
/// failure while activity and cookie store come up) says nothing about whether
/// a session is stored; it gets a longer bound before the single launch attempt.
const AUTO_LOGIN_UNREADABLE_CAP: Duration = Duration::from_secs(6);
const AUTO_LOGIN_PROBE_INTERVAL: Duration = Duration::from_millis(500);

/// One-shot startup marker: the first successful session entry.
static FIRST_ENTER_LIVE: std::sync::Once = std::sync::Once::new();

impl AutoLoginState {
    /// True when a server role error may trigger the one automatic refresh.
    pub fn may_refresh(&self) -> bool {
        self.may_refresh_at(Instant::now())
    }

    fn may_refresh_at(&self, now: Instant) -> bool {
        let budget =
            !self.refresh_attempted || self.refresh_retry_after.is_some_and(|after| now >= after);
        self.enabled && budget && !self.refreshing && !self.restoring
    }

    /// End a refresh that gave no verdict on the session, allowing one more
    /// attempt after the cooldown instead of stranding an expired session.
    fn refresh_inconclusive(&mut self, now: Instant) -> Duration {
        self.refreshing = false;
        self.refresh_started = None;
        let index = (self.refresh_failures as usize).min(AUTO_REFRESH_BACKOFF.len() - 1);
        let delay = AUTO_REFRESH_BACKOFF[index];
        self.refresh_failures = self.refresh_failures.saturating_add(1);
        self.refresh_retry_after = Some(now + delay);
        delay
    }

    /// A healthy session ends the backoff for the next expiry.
    fn refresh_succeeded(&mut self) {
        self.refresh_attempted = false;
        self.refresh_unconfirmed = false;
        self.refresh_retry_after = None;
        self.refresh_failures = 0;
    }

    /// True while the launch path is still retrying an unreadable jar, or a
    /// background probe is outstanding. The frame loop requests repaints so
    /// polling continues without user input.
    pub fn is_warming(&self) -> bool {
        self.probe.is_some() || (self.warmup_started.is_some() && !self.attempted)
    }

    fn reset_warmup(&mut self) {
        self.warmup_started = None;
        self.warmup_last_probe = None;
        self.warmup_note.clear();
        self.probe = None;
    }
}

/// True for the exact server error seen on stale WebView sessions. The name is
/// deliberately kept narrow: other server failures must surface unchanged.
pub fn is_role_error(message: &str) -> bool {
    message.contains("role required") || message.contains("No role validation found")
}

/// Any reply that means the server no longer accepts the session: the role
/// errors above, HTTP 401/403, or the sign-in web page served in place of data.
pub fn is_session_expired_error(message: &str) -> bool {
    is_role_error(message)
        || message.contains("unexpected HTTP status 401")
        || message.contains("unexpected HTTP status 403")
        || message.contains(apprewrite_core::WEB_PAGE_RESPONSE)
}

/// User-facing state while the one automatic re-authentication round-trip runs.
pub const SESSION_EXPIRED_REFRESHING: &str = "Session expired — refreshing…";
/// User-facing state when no automatic refresh is available (already used, or
/// the silent round-trip failed/cancelled). The manual Microsoft button remains.
pub const SESSION_EXPIRED_ACTION: &str = "Session expired. Sign in again.";
/// Idle session-health schedule. `next_due` is a wall-clock deadline, so an app
/// paused for a while notices on its first frame after resume. Deadlines live
/// on a suspend-aware timeline: `Instant` stops while the device sleeps, so
/// time asleep accumulates in `slept` and is added to every `Instant` seen.
#[derive(Debug, Default)]
pub struct SessionHealth {
    next_due: Option<Instant>,
    last_dispatch: Option<Instant>,
    /// Raw (not suspend-adjusted) instant of the previous frame.
    last_frame: Option<Instant>,
    last_frame_wall: Option<SystemTime>,
    slept: Duration,
    /// Quick retries left after a resume check failed (the network is often
    /// still reconnecting right after the screen turns back on).
    resume_retries: u8,
    resume_pending: bool,
    in_flight: bool,
}

/// Five minutes is frequent enough to catch an idle expiry without making the
/// cheap roles call a meaningful share of server traffic.
pub const SESSION_HEALTH_INTERVAL: Duration = Duration::from_secs(300);
/// A failed ping (network, timeout) is retried sooner than the normal interval;
/// it is not treated as an expired session.
pub const SESSION_HEALTH_RETRY: Duration = Duration::from_secs(60);
/// Frame gaps at or above this are treated as an app resume.
pub const SESSION_HEALTH_RESUME_GAP: Duration = Duration::from_secs(2);
/// Debounce for resume-triggered checks so a burst of frames cannot spam the
/// server.
pub const SESSION_HEALTH_MIN_RESUME_GAP: Duration = Duration::from_secs(15);
/// Retry delay for a resume check that failed before the network came back.
pub const SESSION_HEALTH_RESUME_RETRY: Duration = Duration::from_secs(5);
/// Quick-retry count for a resume check before falling back to `SESSION_HEALTH_RETRY`.
pub const SESSION_HEALTH_RESUME_RETRIES: u8 = 3;
/// How often the app-wide refresh reloads the shared dashboard. The idle health
/// ping wakes the frame loop at the same cadence, so this also runs on screens
/// that otherwise paint no frames.
pub const DATA_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

impl SessionHealth {
    /// Start a fresh cycle for a newly established live session. The first
    /// check is one interval away; resume detection still applies.
    pub fn reset(&mut self, now: Instant) {
        let now = self.adjusted(now);
        self.next_due = Some(now + SESSION_HEALTH_INTERVAL);
        self.last_dispatch = None;
        self.last_frame = Some(now - self.slept);
        self.last_frame_wall = Some(SystemTime::now());
        self.resume_retries = 0;
        self.resume_pending = false;
        self.in_flight = false;
    }

    /// Map a raw `Instant` onto the suspend-aware timeline.
    fn adjusted(&self, now: Instant) -> Instant {
        now + self.slept
    }

    /// Record a frame and note whether it followed a pause (long frame gap or
    /// wall-clock time passing while `Instant` was frozen). The flag stays set
    /// until a check is dispatched, so a resume frame coinciding with in-flight
    /// work is not forgotten.
    fn observe_frame(&mut self, now: Instant, wall: SystemTime) {
        if let (Some(last), Some(last_wall)) = (self.last_frame, self.last_frame_wall) {
            let gap = now.saturating_duration_since(last);
            let wall_gap = wall.duration_since(last_wall).unwrap_or_default();
            // Small differences are clock drift; a backwards clock yields zero and is ignored.
            let asleep = wall_gap.saturating_sub(gap);
            if asleep >= SESSION_HEALTH_RESUME_GAP {
                self.slept += asleep;
            }
            if gap >= SESSION_HEALTH_RESUME_GAP || asleep >= SESSION_HEALTH_RESUME_GAP {
                self.resume_pending = true;
            }
        }
        self.last_frame = Some(now);
        self.last_frame_wall = Some(wall);
    }

    fn due(&self, now: Instant) -> bool {
        if self.in_flight {
            return false;
        }
        let now = self.adjusted(now);
        if self.next_due.is_none_or(|due| now >= due) {
            return true;
        }
        self.resume_pending
            && self.last_dispatch.is_none_or(|last| {
                now.saturating_duration_since(last) >= SESSION_HEALTH_MIN_RESUME_GAP
            })
    }

    fn started(&mut self, now: Instant) {
        let now = self.adjusted(now);
        self.in_flight = true;
        self.last_dispatch = Some(now);
        self.next_due = Some(now + SESSION_HEALTH_INTERVAL);
        if std::mem::take(&mut self.resume_pending) {
            self.resume_retries = SESSION_HEALTH_RESUME_RETRIES;
        }
    }

    fn finished(&mut self, now: Instant, healthy: bool) {
        let now = self.adjusted(now);
        self.in_flight = false;
        let delay = if healthy {
            self.resume_retries = 0;
            SESSION_HEALTH_INTERVAL
        } else if self.resume_retries > 0 {
            self.resume_retries -= 1;
            SESSION_HEALTH_RESUME_RETRY
        } else {
            SESSION_HEALTH_RETRY
        };
        self.next_due = Some(now + delay);
    }

    fn repaint_after(&self, now: Instant) -> Option<Duration> {
        if self.in_flight {
            return None;
        }
        let now = self.adjusted(now);
        self.next_due.map(|due| due.saturating_duration_since(now))
    }

    /// Bring the next check forward (never later than already scheduled).
    fn due_within(&mut self, now: Instant, delay: Duration) {
        let soon = self.adjusted(now) + delay;
        if self.next_due.is_none_or(|due| due > soon) {
            self.next_due = Some(soon);
        }
    }

    #[cfg(test)]
    fn force_due(&mut self, now: Instant) {
        self.next_due = Some(self.adjusted(now));
    }
}

/// SSO flow flags only. The session itself still lives in `Session` (UI) and
/// in the worker's single `ApiClient` (server side); there is no second store.
#[derive(Debug, Default)]
pub struct SsoState {
    pub pending: bool,
    /// Guarantees at most one `FinishSso` per browser round-trip.
    pub finish_dispatched: bool,
    /// Guarantees at most one `AdoptWebSession` per web-login round-trip.
    /// Reset on failure so the manual "Finish sign-in" button can retry.
    pub web_session_dispatched: bool,
    /// Names (never values) of the WebView cookies handed to the finish or
    /// adopt leg. Kept for the Diagnostics event log on failure.
    pub cookie_names: String,
}

/// Teacher lookup state for one live class. The cache keeps the outcome for
/// the whole session so reopening a tile never repeats the call, including
/// after a failure.
#[derive(Debug, Default)]
pub struct ClassDetailsCache {
    entries: HashMap<String, ClassDetailsState>,
}

impl ClassDetailsCache {
    pub fn get(&self, key: &str) -> Option<&ClassDetailsState> {
        self.entries.get(key)
    }

    fn begin(&mut self, key: &str) {
        self.entries
            .insert(key.to_owned(), ClassDetailsState::Pending);
    }

    fn finish(&mut self, key: &str, teachers: Vec<ClassTeacher>) {
        if matches!(self.entries.get(key), Some(ClassDetailsState::Pending)) {
            self.entries
                .insert(key.to_owned(), ClassDetailsState::Loaded(teachers));
        }
    }

    fn fail(&mut self, key: &str) {
        if matches!(self.entries.get(key), Some(ClassDetailsState::Pending)) {
            self.entries
                .insert(key.to_owned(), ClassDetailsState::Unavailable);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

#[derive(Debug, Default)]
pub struct NotificationState {
    pub page_size: usize,
    /// One selected option per (notification id, question id).
    pub poll_choice: HashMap<(i64, i64), usize>,
    pub acknowledged: HashSet<i64>,
    pub poll_status: String,
}

pub struct AppState {
    mc: McState,
    session: Session,
    /// The single data source rendered by screens. It holds only live rows
    /// mapped from core DTOs, or nothing before a live session is established.
    view: ViewData,
    pub(crate) storage: Storage,
    /// App-private directory for the auto-login preference file, separate from
    /// `Storage` because desktop tests override the data directory only for that.
    data_dir: Option<PathBuf>,
    worker: Worker,
    screen: Screen,
    history: Vec<Screen>,
    login: LoginState,
    sso: SsoState,
    auto_login: AutoLoginState,
    /// Idle healthy-session schedule (roles ping + resume detection).
    session_health: SessionHealth,
    /// Last shared-dashboard request from the app-wide refresh timer.
    /// Independent of the visible screen.
    last_data_refresh: Option<Instant>,
    /// A lifecycle resume arrived while the worker was busy. The refresh is
    /// kept pending instead of being dropped, then runs on the next idle frame.
    resume_refresh_pending: bool,
    /// Cached student barcode PNG and its stable owner. Decoded pixels and
    /// textures stay in the UI.
    barcode: Option<apprewrite_api::Barcode>,
    /// Whether a card reply for this live session has proven the cached
    /// barcode belongs to it. Every new session hides the cache (files survive
    /// for same-student reuse) until a fresh card reply proves its owner.
    barcode_proven: bool,
    /// User-supplied Attendance splash animation bytes, or `None` for the
    /// bundled GIF. Loaded from app-private storage at startup.
    splash_gif: Option<Arc<Vec<u8>>>,
    /// Shared one-shot CardInfo autoload, reset for every live session.
    card_auto_loaded: bool,
    /// Classes the student added by hand. Persisted in `timetable.json`.
    custom_classes: Vec<UiClass>,
    /// Other students' timetables imported from an export. The student's own
    /// board is always live + `custom_classes`; saved entries are a library.
    saved_timetables: Vec<SavedTimetable>,
    timetable_selected: Option<UiClass>,
    /// Teacher contact for live classes, keyed by the timetable class key.
    class_details: ClassDetailsCache,
    /// CT & Exam panel: open state, inline loading/error and unified rows.
    /// A request is dispatched once on first open and the outcome is cached for
    /// the session; only the error state exposes a manual retry.
    timetable_tests_open: bool,
    timetable_tests_loading: bool,
    timetable_tests_error: Option<String>,
    timetable_tests: Option<TimetableTests>,
    timetable_tests_requested: bool,
    /// OAL rows belong on the main board, not the CT/Exam panel. One read per
    /// live session; a failure is logged and never blocks the IPL schedule.
    oal_auto_loaded: bool,
    oal_loading: bool,
    saved_list_open: bool,
    /// Saved entry whose current-day classes are shown in the person popup.
    saved_view: Option<String>,
    add_open: bool,
    add_form: AddClassForm,
    add_error: String,
    export_open: bool,
    import_open: bool,
    import_text: String,
    import_error: String,
    /// Persisted preferences (diagnostic messages off by default, software
    /// sign-in rendering by default, theme).
    settings: storage::SettingsFile,
    /// One-shot request from Settings to check for an update now. The app shell
    /// owns the network work and consumes this each frame.
    update_check_requested: bool,
    /// Load-time timetable problem (corrupt file or unusable saved rows). Kept
    /// on the app, not in `view`, because entering a live session replaces the
    /// view before the student can open the Timetable screen.
    timetable_notice: Option<String>,
    /// Module whose attendance list was already requested (success or empty)
    /// so entering the class screen does not issue the same call every frame.
    module_attendance_loaded: Option<String>,
    /// One-shot UI autoload guards. They are reset when a live session is
    /// created or destroyed, never on every frame.
    home_auto_loaded: bool,
    timetable_auto_loaded: bool,
    exams_auto_loaded: bool,
    balance_auto_loaded: bool,
    modules_auto_loaded: bool,
    notifications_auto_loaded: bool,
    attendance: AttendanceState,
    home_status: StatusBoard,
    /// A scan queued until the live auth/session state is ready.
    pending_scan: Option<PendingScan>,
    notifications: NotificationState,
    biometrics_enabled: bool,
    /// Typed quick-poll detail kept for building a core `QuickPollResponse`.
    poll_details: HashMap<i64, Vec<QuickPollQuestionList>>,
    last_error: Option<LiveError>,
    status: String,
    log: Vec<String>,
    live_data: HashMap<String, Value>,
    /// Outstanding worker calls, used both for repaint scheduling and the UI
    /// watchdog. The worker still owns command/reply identity.
    pending: HashMap<u64, PendingCall>,
    /// Ids already reported as timed out; their late replies are discarded.
    timed_out_ids: HashSet<u64>,
    /// Saved accounts (`accounts.json`). The active record owns the profile
    /// whose timetable and barcode are loaded.
    accounts: crate::accounts::AccountsFile,
    /// Directory the per-student files (timetable, barcode) are read from and
    /// written to. The storage root until an account owns a sub-profile.
    profile_dir: String,
    /// Cookie header of the adopted live session, bound to the account once
    /// the card reply proves its identity. Never logged.
    session_cookies: String,
    /// Account whose sign-in is being restored, so a different identity is
    /// reported.
    switching_to: Option<String>,
    /// Account a card reply of the current live session proved it belongs
    /// to. Per-account files from this session are written only to it.
    session_bound_key: Option<String>,
    /// The live session came from a visible sign-in the user started, not a
    /// launch restore or refresh.
    session_explicit: bool,
    /// Schedule cache for the active account.
    linked: linked::LinkedState,
}

/// Stable, non-secret identity used to decide whether a cached barcode still
/// belongs to the student whose card is being mapped. The student id wins;
/// the student number is the fallback.
fn barcode_identity(student_id: &str, student_number: &str) -> Option<String> {
    let id = student_id.trim();
    if !id.is_empty() {
        return Some(id.to_owned());
    }
    let number = student_number.trim();
    (!number.is_empty()).then(|| number.to_owned())
}

fn barcode_owner_for(student: &apprewrite_core::model::StudentInfo) -> Option<String> {
    barcode_identity(&student.student_id, &student.student_number)
}

/// Whether a cached barcode owned by `owner` may be shown for `identity`.
/// Without a comparable identity the previous card is not known to belong to
/// another student; an owner-less cache cannot be proven to match a known one.
fn barcode_owner_matches(owner: Option<&str>, identity: Option<&str>) -> bool {
    match (owner, identity) {
        (Some(owner), Some(identity)) => owner == identity,
        (None, Some(_)) => false,
        (_, None) => true,
    }
}

impl AppState {
    pub fn new(android_data_dir: Option<PathBuf>) -> Self {
        apprewrite_platform::startup::mark("Worker::new begin");
        let worker_start = Instant::now();
        let worker = Worker::new();
        apprewrite_platform::startup::mark_since("Worker::new", worker_start);
        Self::new_with_worker(android_data_dir, worker)
    }

    pub(crate) fn new_with_worker(android_data_dir: Option<PathBuf>, worker: Worker) -> Self {
        let init_start = Instant::now();
        apprewrite_platform::startup::mark("AppState init begin");
        let auto_start = Instant::now();
        let auto_enabled = storage::read_auto_login(android_data_dir.as_deref());
        apprewrite_platform::startup::mark_since("read auto-login preference", auto_start);
        let data_dir = android_data_dir.clone();
        let storage_start = Instant::now();
        let storage = storage::open(android_data_dir);
        apprewrite_platform::startup::mark_since("storage open", storage_start);
        let mut state = Self {
            session: Session::default(),
            view: ViewData::default(),
            storage,
            data_dir,
            worker,
            screen: Screen::Login,
            history: Vec::new(),
            login: LoginState::default(),
            sso: SsoState::default(),
            session_health: SessionHealth::default(),
            last_data_refresh: None,
            resume_refresh_pending: false,
            barcode: None,
            barcode_proven: false,
            splash_gif: None,
            card_auto_loaded: false,
            custom_classes: Vec::new(),
            saved_timetables: Vec::new(),
            timetable_selected: None,
            class_details: ClassDetailsCache::default(),
            timetable_tests_open: false,
            timetable_tests_loading: false,
            timetable_tests_error: None,
            timetable_tests: None,
            timetable_tests_requested: false,
            oal_auto_loaded: false,
            oal_loading: false,
            saved_list_open: false,
            saved_view: None,
            add_open: false,
            add_form: AddClassForm::default(),
            add_error: String::new(),
            export_open: false,
            import_open: false,
            import_text: String::new(),
            import_error: String::new(),
            settings: storage::SettingsFile::default(),
            update_check_requested: false,
            timetable_notice: None,
            module_attendance_loaded: None,
            home_auto_loaded: false,
            timetable_auto_loaded: false,
            exams_auto_loaded: false,
            balance_auto_loaded: false,
            mc: McState::default(),
            modules_auto_loaded: false,
            notifications_auto_loaded: false,
            attendance: AttendanceState::default(),
            home_status: StatusBoard::default(),
            pending_scan: None,
            notifications: NotificationState {
                page_size: 2,
                ..Default::default()
            },
            biometrics_enabled: false,
            poll_details: HashMap::new(),
            last_error: None,
            status: "No live session active.".to_owned(),
            log: vec!["App started".to_owned()],
            live_data: HashMap::new(),
            pending: HashMap::new(),
            timed_out_ids: HashSet::new(),
            accounts: crate::accounts::AccountsFile::default(),
            profile_dir: String::new(),
            session_cookies: String::new(),
            switching_to: None,
            session_bound_key: None,
            session_explicit: false,
            linked: linked::LinkedState::default(),
            auto_login: AutoLoginState {
                enabled: auto_enabled,
                launch_refresh: apprewrite_platform::SUPPORTS_BACKGROUND_REFRESH,
                ..Default::default()
            },
        };
        // Saved accounts decide which profile directory holds the per-student
        // files. A corrupt registry is moved aside so startup still succeeds.
        match crate::accounts::read_accounts(&state.storage.directory) {
            Ok(accounts) => state.accounts = accounts,
            Err(err) => {
                state.log.push(format!(
                    "Saved accounts could not be read and were ignored: {err}"
                ));
                // Without a recorded owner, root data belongs to nobody known.
                // Saved only once the bad file is out of the way.
                if crate::accounts::read_root_owner(&state.storage.directory).is_none() {
                    state.accounts.root_locked = true;
                    let moved = !std::path::Path::new(&state.storage.directory)
                        .join(crate::accounts::ACCOUNTS_FILE)
                        .exists();
                    if moved {
                        state.save_accounts();
                    }
                }
            }
        }
        // Registries from earlier builds: record who owns the root profile.
        if let Some(owner) = state
            .accounts
            .accounts
            .iter()
            .find(|record| record.root_profile)
            .map(|record| record.key.clone())
            && crate::accounts::read_root_owner(&state.storage.directory).is_none()
            && let Err(err) = crate::accounts::write_root_owner(&state.storage.directory, &owner)
        {
            state.log.push(format!("Saved accounts: {err}"));
        }
        // Registries from before the primary account was recorded: the
        // earliest added account is the primary one.
        if state.accounts.ensure_primary() {
            state.save_accounts();
        }
        // The app stopped mid-swap: put the active account's saved jar back
        // before any automatic sign-in.
        if let Some(restore) = state.accounts.pending_restore.take() {
            state
                .log
                .push("Restoring sign-in cookies after an interrupted refresh".to_owned());
            state.put_back_jar(&restore);
            state.save_accounts();
        }
        let profile_start = Instant::now();
        state.load_profile();
        state.sync_account_saved_timetables();
        apprewrite_platform::startup::mark_since("profile read", profile_start);
        // The custom Attendance splash is a user asset kept across updates; a
        // corrupt or oversized file is ignored so the bundled animation shows.
        state.splash_gif = storage::read_splash_gif(&state.storage.directory).map(Arc::new);
        // Preferences are app-owned and may be missing on first launch.
        // Storage owns their format-level migrations and recoverable diagnostics.
        let settings_start = Instant::now();
        let loaded = storage::load_settings(&state.storage.directory);
        state.settings = loaded.settings;
        state.log.extend(loaded.diagnostics);
        apprewrite_platform::startup::mark_since("settings load", settings_start);
        // Launch restoration is deliberately not started here: the warm-up
        // window must begin on the first real frame, not inside construction,
        // or a slow cold start can spend it before the UI loop ever runs.
        apprewrite_platform::startup::mark_since("AppState init done", init_start);
        state
    }

    pub fn navigate(&mut self, screen: Screen) {
        if self.screen != screen && !self.mc.writing() {
            self.leave_screen(&screen);
            self.history.push(self.screen.clone());
            self.screen = screen;
            self.timetable_selected = None;
        }
    }

    pub fn back(&mut self) {
        if self.mc.writing() {
            return;
        }
        if let Some(prev) = self.history.pop() {
            self.leave_screen(&prev);
            self.screen = prev;
        }
    }

    /// Per-screen cleanup when navigating away. Leaving Attendance drops the
    /// shown check-in result so the screen returns to its idle animation.
    fn leave_screen(&mut self, next: &Screen) {
        if let Some(id) = self.mc.leave(&self.screen, next) {
            self.pending.remove(&id);
            self.timed_out_ids.insert(id);
        }
        if self.screen == Screen::Attendance && *next != Screen::Attendance {
            self.dismiss_attendance_summary();
        }
    }

    /// Close the topmost app-owned overlay, returning whether one was closed.
    /// The order matches the visual stacking (person popup above the saved
    /// list, which opens above the timetable's own modals).
    pub fn dismiss_overlay(&mut self) -> bool {
        if self.linked.close_view() {
            return true;
        }
        if self.saved_view.take().is_some() {
            return true;
        }
        if std::mem::take(&mut self.saved_list_open) {
            return true;
        }
        if self.timetable_selected.take().is_some() {
            return true;
        }
        if std::mem::take(&mut self.add_open) {
            return true;
        }
        if std::mem::take(&mut self.export_open) {
            return true;
        }
        if std::mem::take(&mut self.import_open) {
            return true;
        }
        if std::mem::take(&mut self.attendance.remark_open) {
            return true;
        }
        false
    }

    /// Hardware/app back handling: dismiss the top overlay, otherwise navigate
    /// back when history exists. The root screen deliberately ignores back
    /// instead of exiting the activity.
    pub fn handle_back(&mut self) -> bool {
        if self.dismiss_overlay() {
            return true;
        }
        if !self.history.is_empty() {
            self.back();
            return true;
        }
        false
    }

    /// Persist a preference change. Failures stay in the event log; the UI
    /// keeps the selected value for this session so the control never snaps
    /// back without explanation.
    fn persist_settings(&mut self) {
        if let Err(err) = storage::write_settings(&self.storage.directory, &self.settings) {
            self.log.push(format!("Settings could not be saved: {err}"));
        }
    }

    /// Persisted theme preference.
    pub fn theme_choice(&self) -> ThemeChoice {
        self.settings.theme
    }

    /// Persisted named color-theme id. Unknown or missing ids fall back to
    /// `classic`, which keeps the built-in palette.
    pub fn color_theme(&self) -> &str {
        &self.settings.color_theme
    }

    /// Select a named color theme. `name` is shown in the status line so the
    /// Settings row and the rest of the app agree on what changed.
    pub fn set_color_theme(&mut self, id: &str, name: &str) {
        if self.settings.color_theme == id {
            return;
        }
        self.settings.color_theme = id.to_owned();
        self.status = format!("{name} color theme selected.");
        self.persist_settings();
    }

    /// Persisted sign-in WebView rendering mode.
    pub fn webview_rendering(&self) -> WebViewRendering {
        self.settings.webview_rendering
    }

    /// Persisted diagnostic-message visibility.
    pub fn show_diagnostics(&self) -> bool {
        self.settings.show_diagnostics
    }

    /// Persisted OAL-row visibility.
    pub fn show_oal(&self) -> bool {
        self.settings.show_oal
    }

    /// Experimental direct-SAML automatic refresh.
    pub fn direct_saml_refresh(&self) -> bool {
        self.settings.direct_saml_refresh
    }

    /// Whether the QR scanner runs the on-device CNN locator.
    pub fn qr_enhanced_detection(&self) -> bool {
        self.settings.qr_enhanced_detection
    }

    /// Whether the student barcode is drawn on Home.
    pub fn show_barcode_home(&self) -> bool {
        self.settings.show_barcode_home
    }

    /// Whether the student barcode is drawn on More.
    pub fn show_barcode_more(&self) -> bool {
        self.settings.show_barcode_more
    }

    /// The custom Attendance splash animation, when the student replaced the
    /// bundled one.
    pub fn splash_gif(&self) -> Option<&Arc<Vec<u8>>> {
        self.splash_gif.as_ref()
    }

    /// Persisted splash scale as a whole percent in
    /// `SPLASH_SCALE_MIN..=SPLASH_SCALE_MAX`.
    pub fn splash_scale_percent(&self) -> u8 {
        self.settings
            .splash_scale
            .clamp(SPLASH_SCALE_MIN, SPLASH_SCALE_MAX)
    }

    /// Persisted splash scale as a multiplier for the fitted dancer size.
    pub fn splash_scale(&self) -> f32 {
        f32::from(self.splash_scale_percent()) / 100.0
    }

    /// Custom splash picture magnification as a whole percent in
    /// `SPLASH_ZOOM_MIN..=SPLASH_ZOOM_MAX`.
    pub fn splash_zoom_percent(&self) -> u8 {
        self.settings
            .splash_zoom
            .clamp(SPLASH_ZOOM_MIN, SPLASH_ZOOM_MAX)
    }

    /// Persisted custom splash picture magnification (`1.0` = fitted).
    pub fn splash_zoom(&self) -> f32 {
        f32::from(self.splash_zoom_percent()) / 100.0
    }

    /// Persisted custom splash picture pan in whole percent, `-100..=100` per
    /// axis. Positive means moving the visible crop toward the picture's
    /// right/bottom edge.
    pub fn splash_pan_percent(&self) -> (i16, i16) {
        (
            self.settings.splash_pan_x.clamp(-100, 100),
            self.settings.splash_pan_y.clamp(-100, 100),
        )
    }

    /// Persisted custom splash picture pan, each axis `-1.0..=1.0`.
    pub fn splash_pan(&self) -> (f32, f32) {
        let (x, y) = self.splash_pan_percent();
        (f32::from(x) / 100.0, f32::from(y) / 100.0)
    }

    /// Whether Settings shows the live Attendance animation preview.
    pub fn show_splash_preview(&self) -> bool {
        self.settings.splash_preview_visible
    }

    /// Experimental QR camera pipeline speedup.
    pub fn experimental_speedup_cam(&self) -> bool {
        self.settings.experimental_speedup_cam
    }

    /// Experimental full-frame fast QR decode speedup.
    pub fn experimental_camera_decode_speedup(&self) -> bool {
        self.settings.experimental_camera_decode_speedup
    }

    /// Test-only view of the one-time theme migration marker. The marker is an
    /// implementation detail of the settings file, not app-facing state.
    #[cfg(test)]
    pub(crate) fn theme_migrated_to_system(&self) -> bool {
        self.settings.theme_migrated_to_system
    }

    pub fn set_show_oal(&mut self, visible: bool) {
        if self.settings.show_oal == visible {
            return;
        }
        self.settings.show_oal = visible;
        self.status = if visible {
            "OAL classes shown.".to_owned()
        } else {
            "OAL classes hidden.".to_owned()
        };
        self.persist_settings();
    }

    pub fn set_webview_rendering(&mut self, mode: WebViewRendering) {
        if self.settings.webview_rendering == mode {
            return;
        }
        self.settings.webview_rendering = mode;
        self.status = format!(
            "{} rendering selected for the next sign-in window.",
            mode.label()
        );
        self.log.push(format!(
            "Sign-in WebView rendering set to {}",
            mode.as_extra()
        ));
        self.persist_settings();
    }

    pub fn set_direct_saml_refresh(&mut self, enabled: bool) {
        if self.settings.direct_saml_refresh == enabled {
            return;
        }
        self.settings.direct_saml_refresh = enabled;
        self.log.push(format!(
            "Direct SAML refresh {}",
            if enabled { "enabled" } else { "disabled" }
        ));
        self.status = if enabled {
            "Direct SAML refresh on; the next automatic refresh will mint its entry URL.".to_owned()
        } else {
            "Direct SAML refresh off; the NPGo sign-in page is used.".to_owned()
        };
        self.persist_settings();
    }

    pub fn set_show_barcode_home(&mut self, visible: bool) {
        if self.settings.show_barcode_home == visible {
            return;
        }
        self.settings.show_barcode_home = visible;
        self.status = if visible {
            "Barcode shown on Home.".to_owned()
        } else {
            "Barcode hidden on Home.".to_owned()
        };
        self.persist_settings();
    }

    pub fn set_show_barcode_more(&mut self, visible: bool) {
        if self.settings.show_barcode_more == visible {
            return;
        }
        self.settings.show_barcode_more = visible;
        self.status = if visible {
            "Barcode shown on More.".to_owned()
        } else {
            "Barcode hidden on More.".to_owned()
        };
        self.persist_settings();
    }

    pub fn set_experimental_speedup_cam(&mut self, enabled: bool) {
        if self.settings.experimental_speedup_cam == enabled {
            return;
        }
        self.settings.experimental_speedup_cam = enabled;
        self.log.push(format!(
            "Experimental speedup-cam {}",
            if enabled { "enabled" } else { "disabled" }
        ));
        self.status = if enabled {
            "Experimental speedup-cam on for the next QR scan.".to_owned()
        } else {
            "Experimental speedup-cam off.".to_owned()
        };
        self.persist_settings();
    }

    pub fn set_experimental_camera_decode_speedup(&mut self, enabled: bool) {
        if self.settings.experimental_camera_decode_speedup == enabled {
            return;
        }
        self.settings.experimental_camera_decode_speedup = enabled;
        self.log.push(format!(
            "Experimental camera-decode speedup {}",
            if enabled { "enabled" } else { "disabled" }
        ));
        self.status = if enabled {
            "Experimental camera-decode speedup on for the next QR scan.".to_owned()
        } else {
            "Experimental camera-decode speedup off.".to_owned()
        };
        self.persist_settings();
    }

    /// Persist a new splash scale. Values are clamped to
    /// `SPLASH_SCALE_MIN..=SPLASH_SCALE_MAX`.
    pub fn set_splash_scale(&mut self, percent: u8) {
        let percent = percent.clamp(SPLASH_SCALE_MIN, SPLASH_SCALE_MAX);
        if self.settings.splash_scale == percent {
            return;
        }
        self.settings.splash_scale = percent;
        self.persist_settings();
    }

    /// Persist a new custom splash picture magnification. Values are clamped
    /// to `SPLASH_ZOOM_MIN..=SPLASH_ZOOM_MAX`.
    pub fn set_splash_zoom(&mut self, percent: u8) {
        let percent = percent.clamp(SPLASH_ZOOM_MIN, SPLASH_ZOOM_MAX);
        if self.settings.splash_zoom == percent {
            return;
        }
        self.settings.splash_zoom = percent;
        self.persist_settings();
    }

    /// Persist the custom splash picture pan, each axis clamped to `-100..=100`.
    pub fn set_splash_pan(&mut self, x: i16, y: i16) {
        let x = x.clamp(-100, 100);
        let y = y.clamp(-100, 100);
        if self.settings.splash_pan_x == x && self.settings.splash_pan_y == y {
            return;
        }
        self.settings.splash_pan_x = x;
        self.settings.splash_pan_y = y;
        self.persist_settings();
    }

    /// Show or hide the live animation preview on the Settings page.
    pub fn set_show_splash_preview(&mut self, visible: bool) {
        if self.settings.splash_preview_visible == visible {
            return;
        }
        self.settings.splash_preview_visible = visible;
        self.persist_settings();
    }

    /// Re-read the custom splash after the Android picker replaced it.
    pub fn reload_splash_gif(&mut self) {
        self.splash_gif = storage::read_splash_gif(&self.storage.directory).map(Arc::new);
        self.status = if self.splash_gif.is_some() {
            "Custom Attendance animation saved.".to_owned()
        } else {
            "Bundled Attendance animation in use.".to_owned()
        };
        self.log.push(self.status.clone());
    }

    /// Drop the custom splash and go back to the bundled animation.
    pub fn clear_splash_gif(&mut self) {
        storage::remove_splash_gif(&self.storage.directory);
        self.splash_gif = None;
        self.status = "Bundled Attendance animation restored.".to_owned();
        self.log.push(self.status.clone());
    }

    pub fn set_show_diagnostics(&mut self, enabled: bool) {
        if self.settings.show_diagnostics == enabled {
            return;
        }
        self.settings.show_diagnostics = enabled;
        self.log.push(format!(
            "Diagnostic messages {}",
            if enabled { "shown" } else { "hidden" }
        ));
        self.persist_settings();
    }

    /// Turn the scanner's on-device CNN locator on or off.
    pub fn set_qr_enhanced_detection(&mut self, enabled: bool) {
        if self.settings.qr_enhanced_detection == enabled {
            return;
        }
        self.settings.qr_enhanced_detection = enabled;
        self.log.push(format!(
            "Enhanced QR detection {}",
            if enabled { "enabled" } else { "disabled" }
        ));
        self.persist_settings();
    }

    /// Unix seconds of the last automatic update check (`0` means never).
    pub fn last_update_check(&self) -> i64 {
        self.settings.last_update_check
    }

    /// Record that an automatic check was attempted. Persisting the attempt
    /// (not just success) keeps the app to one check per day even when the
    /// device is offline.
    pub fn set_last_update_check(&mut self, at: i64) {
        if self.settings.last_update_check == at {
            return;
        }
        self.settings.last_update_check = at;
        self.persist_settings();
    }

    /// Ask the app shell to check for an update on the next frame. Settings
    /// only queues the request; the shell owns the network and the prompt.
    pub fn request_update_check(&mut self) {
        self.update_check_requested = true;
    }

    /// Consume a queued manual check request.
    pub fn take_update_check_request(&mut self) -> bool {
        std::mem::take(&mut self.update_check_requested)
    }

    pub fn set_theme(&mut self, theme: ThemeChoice) {
        if self.settings.theme == theme {
            return;
        }
        self.settings.theme = theme;
        self.log
            .push(format!("Theme preference set to {}", theme.label()));
        self.persist_settings();
    }

    /// Record that the user copied the exported timetable JSON.
    pub fn note_timetable_copied(&mut self) {
        self.status = "Timetable JSON copied.".to_owned();
    }

    /// Surface a short settings-action result (for example a picker that this
    /// platform cannot open). Kept small so callers do not touch `status`
    /// directly.
    pub fn note_settings_action(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.log.push(message.clone());
        self.status = message;
    }

    /// Record that the user copied a teacher's email address.
    pub fn note_teacher_email_copied(&mut self) {
        self.status = "Teacher email copied.".to_owned();
    }

    /// Whether a live session has been established.
    pub fn is_logged_in(&self) -> bool {
        self.session.logged_in
    }

    /// Defensive live-network guard; there is no user-facing toggle.
    pub fn is_live_enabled(&self) -> bool {
        self.session.live_enabled
    }

    /// Configured base URL for the live client.
    pub fn base_url(&self) -> &str {
        &self.session.base_url
    }

    /// Editable base URL for the manual session-import form.
    pub fn base_url_mut(&mut self) -> &mut String {
        &mut self.session.base_url
    }

    /// The current role label, if it is a real value rather than the session
    /// fallback placeholder.
    pub fn role_name(&self) -> Option<&str> {
        real_name(&self.session.role)
    }

    /// The real student name, if one has been loaded. The session fallback is
    /// a placeholder, not a name.
    pub fn display_name(&self) -> Option<&str> {
        real_name(&self.view.student.name).or_else(|| real_name(&self.session.user_name))
    }

    /// The single data source rendered by screens. Read-only callers must not
    /// assume they can mutate it; commands own state transitions.
    pub fn view(&self) -> &ViewData {
        &self.view
    }

    /// The active route.
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Prior routes, oldest first. `navigate` remains the only route-changing
    /// command.
    pub fn history(&self) -> &[Screen] {
        &self.history
    }

    /// The current user-visible status line.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// The full in-session event log.
    pub fn log(&self) -> &[String] {
        &self.log
    }

    /// A timetable load-time problem, if any.
    pub fn timetable_notice(&self) -> Option<&str> {
        self.timetable_notice.as_deref()
    }

    /// The login form and manual SSO fallback inputs.
    pub fn login_form(&self) -> &LoginState {
        &self.login
    }

    /// Editable login form fields. Callers must not hold this borrow across a
    /// login/SSO command.
    pub fn login_form_mut(&mut self) -> &mut LoginState {
        &mut self.login
    }

    /// Whether an SSO/WebView sign-in round-trip is in progress.
    pub fn sso_pending(&self) -> bool {
        self.sso.pending
    }

    /// True while launch restoration or the automatic refresh runs without a
    /// visible sign-in window, so the UI shows progress instead of manual steps.
    pub fn background_sign_in(&self) -> bool {
        self.sso.pending && (self.auto_login.restoring || self.auto_login.refreshing)
    }

    /// Whether the launch path is still retrying an unreadable WebView jar.
    pub fn is_warming(&self) -> bool {
        self.auto_login.is_warming()
    }

    /// The last user-visible error, if any.
    pub fn last_error(&self) -> Option<&apprewrite_api::UiError> {
        self.last_error.as_ref()
    }

    /// The current exam view. Read-only callers (including custom screens) must
    /// not mutate the shared view directly.
    pub fn exam_result(&self) -> &UiExamResult {
        &self.view.exam
    }

    /// Borrow the cached barcode image and its stable owner for UI sync. The
    /// image is exposed only after a card reply for the current live session
    /// proves the owner, so a new student never sees the previous one's barcode
    /// while their card is still loading.
    pub fn barcode(&self) -> Option<&apprewrite_api::Barcode> {
        self.barcode.as_ref().filter(|_| self.barcode_proven)
    }

    /// Classes shown on Home and the Timetable: live rows plus the student's
    /// own custom classes projected into the current week. Saved people's
    /// timetables are a separate library and never replace the student's board.
    pub fn home_classes(&self) -> Vec<UiClass> {
        self.home_classes_at(Local::now().date_naive())
    }

    /// Testable form of [`home_classes`] with an explicit reference date.
    /// Recurring classes appear once on their weekday in that date's week.
    pub(crate) fn home_classes_at(&self, today: NaiveDate) -> Vec<UiClass> {
        // From Saturday the board switches to the next academic week; project
        // recurring custom classes into it instead of the finished Mon-Fri.
        let weekday = today.weekday().num_days_from_monday();
        let projection = if weekday >= 5 {
            today + chrono::Duration::days(i64::from(7 - weekday))
        } else {
            today
        };
        let mut classes = self.view.classes.clone();
        classes.extend(self.custom_classes.iter().map(|class| {
            let mut occurrence = class.clone();
            if occurrence.repeat_weekly {
                occurrence.date = apprewrite_api::model::weekly_occurrence(class.date, projection);
            }
            occurrence
        }));
        if !self.settings.show_oal {
            classes.retain(|class| class.kind != ClassKind::Oal);
        }
        classes
    }

    fn persist_timetable(&mut self) -> Result<(), String> {
        self.linked.invalidate_shared();
        storage::write_timetable(
            &self.profile_dir,
            &storage::TimetableFile {
                custom_classes: self.custom_classes.clone(),
                saved: self.saved_timetables.clone(),
            },
        )
    }

    /// Persist a completed change and report it. A save failure is appended to
    /// the truthful status instead of being silently dropped.
    fn status_after_save(&mut self, message: String) {
        match self.persist_timetable() {
            Ok(()) => {
                // A successful save replaces whatever the load-time warning was
                // about, so the warning no longer applies.
                self.timetable_notice = None;
                self.status = message;
            }
            Err(err) => {
                let text = format!("{message} (could not save: {err})");
                self.log.push(text.clone());
                self.status = text;
                // A failed local save is a real error, so it stays visible even
                // when diagnostic messages are off.
                self.last_error = Some(LiveError {
                    kind: crate::live::LiveErrorKind::Other,
                    message: format!("Could not save the timetable: {err}"),
                });
            }
        }
    }

    /// A key that is unique among every class the app can display.
    fn custom_class_key(&self, date: NaiveDate, start: &str) -> String {
        let base = format!(
            "custom-{}-{}",
            date.format("%Y%m%d"),
            start.replace(':', "")
        );
        let mut key = base.clone();
        let mut suffix = 2;
        while self.custom_classes.iter().any(|class| class.key == key)
            || self.view.classes.iter().any(|class| class.key == key)
        {
            key = format!("{base}-{suffix}");
            suffix += 1;
        }
        key
    }

    /// Close every timetable overlay before opening a different one. The
    /// 3-dot popup itself is closed by the caller with `ui.close()`.
    fn close_timetable_overlays(&mut self) {
        self.add_open = false;
        self.export_open = false;
        self.import_open = false;
        self.saved_list_open = false;
        self.saved_view = None;
    }

    /// Open the add-class modal. An untouched form defaults to today's weekday
    /// (or Monday on a weekend); a form with typed details keeps the student's
    /// own weekday. Only one timetable modal is active at a time.
    pub fn open_add_modal(&mut self) {
        self.close_timetable_overlays();
        self.add_open = true;
        self.add_error.clear();
        if self.add_form.subject.trim().is_empty()
            && self.add_form.blk.trim().is_empty()
            && self.add_form.unit.trim().is_empty()
        {
            self.add_form.weekday = Some(default_weekday(Local::now().date_naive()));
        }
    }

    /// Open the class-detail sheet and, for a live timetable row, request its
    /// teacher list once per class key. Custom classes and saved/imported
    /// snapshots never call the server.
    pub fn open_timetable_detail(&mut self, class: UiClass) {
        let key = class.key.clone();
        // Custom/imported rows have no server-side class-details row. Leave the
        // session check to `request_class_details` so a stale login still gets
        // the inline "unavailable" state instead of an empty sheet.
        let is_live =
            class.kind != ClassKind::Custom && self.view.classes.iter().any(|row| row.key == key);
        self.timetable_selected = Some(class);
        if is_live {
            self.request_class_details(key);
        }
    }

    /// Fetch teacher contact for one class key. A pending, loaded or failed
    /// entry suppresses duplicate calls; the sheet reads that state directly.
    fn request_class_details(&mut self, key: String) {
        if key.trim().is_empty() || self.class_details.get(&key).is_some() {
            return;
        }
        self.class_details.begin(&key);
        if !self.session.live_enabled {
            self.class_details.fail(&key);
            return;
        }
        self.send_class_details(key);
    }

    /// Re-fetch class details for the attendance status even when the teacher
    /// list is cached: the admin site can mark attendance at any time, so the
    /// periodic Home status check must not be suppressed by that cache.
    fn request_class_status(&mut self, key: String) {
        if key.trim().is_empty()
            || matches!(
                self.class_details.get(&key),
                Some(ClassDetailsState::Pending)
            )
            || !self.session.live_enabled
        {
            return;
        }
        self.send_class_details(key);
    }

    fn send_class_details(&mut self, key: String) {
        // A teacher lookup for the same class may already be in flight; its
        // reply carries the status too.
        if self
            .pending
            .values()
            .any(|call| call.class_details_key.as_deref() == Some(key.as_str()))
        {
            return;
        }
        let label = "Class details";
        self.home_status.class_request_sent(&key);
        self.log.push(format!("→ {label} [typed core call]"));
        let id = self
            .worker
            .typed(TypedOp::ClassDetails { key: key.clone() }, label);
        self.pending.insert(
            id,
            PendingCall {
                label: label.to_owned(),
                started: Instant::now(),
                budget: apprewrite_core::error::REQUEST_TIMEOUT + REPLY_WATCHDOG_SLACK,
                mc: false,
                class_details_key: Some(key),
                timetable_tests: false,
                oal_classes: false,
            },
        );
    }

    pub fn open_export_modal(&mut self) {
        self.close_timetable_overlays();
        self.export_open = true;
    }

    pub fn open_import_modal(&mut self) {
        self.close_timetable_overlays();
        self.import_open = true;
        self.import_error.clear();
    }

    pub fn open_saved_list(&mut self) {
        self.close_timetable_overlays();
        self.saved_list_open = true;
    }

    /// Show one saved person's timetable, replacing the list modal.
    pub fn open_saved_view(&mut self, id: &str) {
        if self.saved_timetable(id).is_none() {
            return;
        }
        self.close_timetable_overlays();
        self.saved_view = Some(id.to_owned());
    }

    pub fn saved_timetable(&self, id: &str) -> Option<&SavedTimetable> {
        self.saved_timetables.iter().find(|entry| entry.id == id)
    }

    /// Classes the student added by hand.
    pub fn custom_classes(&self) -> &[UiClass] {
        &self.custom_classes
    }

    /// Imported timetables kept as a named-person library.
    pub fn saved_timetables(&self) -> &[SavedTimetable] {
        &self.saved_timetables
    }

    /// Saved entry whose current-day classes are shown in the person popup.
    pub fn saved_view(&self) -> Option<&str> {
        self.saved_view.as_deref()
    }

    /// The class whose detail sheet is open.
    pub fn selected_class(&self) -> Option<&UiClass> {
        self.timetable_selected.as_ref()
    }

    /// Cached teacher lookup for one timetable class key.
    pub fn class_details(&self, key: &str) -> Option<&ClassDetailsState> {
        self.class_details.get(key)
    }

    pub fn timetable_tests_open(&self) -> bool {
        self.timetable_tests_open
    }

    pub fn timetable_tests_loading(&self) -> bool {
        self.timetable_tests_loading
    }

    pub fn timetable_tests_error(&self) -> Option<&str> {
        self.timetable_tests_error.as_deref()
    }

    pub fn timetable_tests(&self) -> Option<&TimetableTests> {
        self.timetable_tests.as_ref()
    }

    pub fn saved_list_open(&self) -> bool {
        self.saved_list_open
    }

    pub fn add_open(&self) -> bool {
        self.add_open
    }

    pub fn add_form(&self) -> &AddClassForm {
        &self.add_form
    }

    pub fn add_form_mut(&mut self) -> &mut AddClassForm {
        &mut self.add_form
    }

    pub fn add_error(&self) -> &str {
        &self.add_error
    }

    /// Clear the inline add-class error after the user edits the form.
    pub fn clear_add_error(&mut self) {
        self.add_error.clear();
    }

    pub fn export_open(&self) -> bool {
        self.export_open
    }

    pub fn import_open(&self) -> bool {
        self.import_open
    }

    pub fn import_text_mut(&mut self) -> &mut String {
        &mut self.import_text
    }

    pub fn import_error(&self) -> &str {
        &self.import_error
    }

    /// Validate the add-class form and append the class. On failure nothing is
    /// added and the inline error is recorded here for the modal.
    pub fn add_custom_class(&mut self) -> Result<(), String> {
        match self.try_add_custom_class() {
            Ok(()) => Ok(()),
            Err(error) => {
                self.add_error = error.clone();
                Err(error)
            }
        }
    }

    fn try_add_custom_class(&mut self) -> Result<(), String> {
        let (date, subject, start, end, location) = self.add_form.validated()?;
        let key = self.custom_class_key(date, &start);
        self.custom_classes.push(UiClass {
            key,
            date,
            subject,
            location,
            start,
            end,
            kind: ClassKind::Custom,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: true,
        });
        self.add_form = AddClassForm::default();
        self.add_error.clear();
        self.add_open = false;
        self.status_after_save("Class added.".to_owned());
        Ok(())
    }

    /// Only the student's own custom classes can be deleted; live and saved
    /// rows are never removed individually.
    pub fn can_delete_custom(&self, key: &str) -> bool {
        self.custom_classes.iter().any(|class| class.key == key)
    }

    pub fn delete_custom_class(&mut self, key: &str) -> bool {
        if !self.can_delete_custom(key) {
            return false;
        }
        let before = self.custom_classes.len();
        self.custom_classes.retain(|class| class.key != key);
        if self.custom_classes.len() == before {
            return false;
        }
        self.timetable_selected = None;
        self.status_after_save("Class deleted.".to_owned());
        true
    }

    /// Export the student's own timetable as pretty JSON, limited to the
    /// current calendar week (Mon–Fri); other weeks, weekends and saved
    /// people's rows are excluded.
    pub fn export_timetable_json(&self) -> String {
        let exported_at = Local::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.export_timetable_json_at(&exported_at)
    }

    pub fn export_timetable_json_at(&self, exported_at: &str) -> String {
        self.export_timetable_json_for_week(exported_at, Local::now().date_naive())
    }

    pub fn export_timetable_json_for_week(&self, exported_at: &str, today: NaiveDate) -> String {
        let (monday, next_monday) = week_bounds(today);
        let owner = self
            .display_name()
            .unwrap_or(storage::TIMETABLE_OWNER_FALLBACK);
        let classes: Vec<UiClass> = self
            .home_classes_at(today)
            .into_iter()
            .filter(|class| class.date >= monday && class.date < next_monday)
            .collect();
        let payload = json!({
            "format": TIMETABLE_FORMAT,
            "version": TIMETABLE_VERSION,
            "owner": owner,
            "exported_at": exported_at,
            "classes": classes,
        });
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Parse a pasted timetable (export wrapper or bare class array) and save
    /// it as a named person's library entry. Nothing changes unless every row
    /// is usable and the file writes; a failure is recorded as the modal's inline error.
    pub fn import_timetable_from_text(&mut self) -> Result<(String, usize), String> {
        let result = self.try_import_timetable_from_text();
        if let Err(error) = &result {
            self.import_error = error.clone();
        }
        result
    }

    fn try_import_timetable_from_text(&mut self) -> Result<(String, usize), String> {
        let text = self.import_text.trim();
        if text.is_empty() {
            return Err("Paste a timetable JSON first.".to_owned());
        }
        let value: Value =
            serde_json::from_str(text).map_err(|err| format!("Invalid JSON: {err}"))?;
        let (owner, classes) = match value {
            Value::Array(items) => (storage::TIMETABLE_OWNER_FALLBACK.to_owned(), items),
            Value::Object(mut map) => {
                if let Some(format) = map.get("format").and_then(Value::as_str) {
                    if format != TIMETABLE_FORMAT {
                        return Err(format!("Unsupported timetable format “{format}”."));
                    }
                }
                match map.get("version") {
                    None => {}
                    Some(Value::Number(version))
                        if version.as_u64() == Some(u64::from(TIMETABLE_VERSION)) => {}
                    Some(version) => {
                        return Err(format!("Unsupported timetable version {version}."));
                    }
                }
                let Some(classes) = map.remove("classes") else {
                    return Err("Missing `classes` array.".to_owned());
                };
                let classes = classes
                    .as_array()
                    .cloned()
                    .ok_or_else(|| "`classes` must be an array.".to_owned())?;
                let owner = map
                    .get("owner")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|owner| !owner.is_empty())
                    .unwrap_or(storage::TIMETABLE_OWNER_FALLBACK)
                    .to_owned();
                (owner, classes)
            }
            _ => return Err("Expected a timetable object or a class array.".to_owned()),
        };
        let mut parsed = Vec::with_capacity(classes.len());
        for (index, item) in classes.into_iter().enumerate() {
            let class: UiClass = serde_json::from_value(item)
                .map_err(|err| format!("Class {}: {err}", index + 1))?;
            if !class.is_valid() {
                return Err(format!(
                    "Class {} needs a subject and HH:MM start/end times.",
                    index + 1
                ));
            }
            parsed.push(class);
        }
        let count = parsed.len();
        let saved_at = Local::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let mut next = self.saved_timetables.clone();
        if let Some(existing) = next
            .iter_mut()
            .find(|entry| entry.owner.eq_ignore_ascii_case(&owner))
        {
            existing.owner = owner.clone();
            existing.classes = parsed;
            existing.saved_at = saved_at;
        } else {
            let id = next_saved_id(&next);
            next.push(SavedTimetable {
                id,
                owner: owner.clone(),
                classes: parsed,
                saved_at,
            });
        }
        storage::write_timetable(
            &self.profile_dir,
            &storage::TimetableFile {
                custom_classes: self.custom_classes.clone(),
                saved: next.clone(),
            },
        )
        .map_err(|err| format!("Could not save the imported timetable: {err}"))?;
        self.saved_timetables = next;
        self.timetable_selected = None;
        self.import_open = false;
        self.import_text.clear();
        self.import_error.clear();
        self.status = format!("Imported {count} classes from {owner}");
        Ok((owner, count))
    }

    /// Delete one saved person's timetable and persist the change. A save
    /// failure leaves both the library and the modal state untouched.
    pub fn delete_saved_timetable(&mut self, id: &str) -> Result<(), String> {
        let Some(index) = self
            .saved_timetables
            .iter()
            .position(|entry| entry.id == id)
        else {
            return Err("Saved timetable not found.".to_owned());
        };
        let mut next = self.saved_timetables.clone();
        let removed = next.remove(index);
        if let Err(err) = storage::write_timetable(
            &self.profile_dir,
            &storage::TimetableFile {
                custom_classes: self.custom_classes.clone(),
                saved: next.clone(),
            },
        ) {
            let message = format!("Could not delete the saved timetable: {err}");
            self.log.push(message.clone());
            self.status = message.clone();
            self.last_error = Some(LiveError {
                kind: crate::live::LiveErrorKind::Other,
                message: message.clone(),
            });
            return Err(message);
        }
        self.saved_timetables = next;
        if self.saved_view.as_deref() == Some(id) {
            self.saved_view = None;
        }
        self.status = format!("Removed {}'s saved timetable.", removed.owner);
        Ok(())
    }

    fn guard_live(&mut self) -> bool {
        if self.session.live_enabled {
            true
        } else {
            self.last_error = Some(LiveError::disabled());
            self.status = "Blocked: live network is unavailable".to_owned();
            false
        }
    }

    fn track_call(&mut self, id: u64, label: &str) {
        self.pending.insert(
            id,
            PendingCall {
                label: label.to_owned(),
                started: Instant::now(),
                budget: apprewrite_core::error::REQUEST_TIMEOUT + REPLY_WATCHDOG_SLACK,
                mc: false,
                class_details_key: None,
                timetable_tests: false,
                oal_classes: false,
            },
        );
    }

    /// True while a worker call (or a browser round-trip) is outstanding. The
    /// frame loop uses this to keep repainting so replies actually drain.
    pub fn has_pending_work(&self) -> bool {
        !self.pending.is_empty() || self.sso.pending || self.linked.busy()
    }

    fn request_pending(&self, label: &str) -> bool {
        self.pending.values().any(|call| call.label == label)
    }

    /// A screen with no data yet is "loading" while its own request is in
    /// flight, or while other work holds back its one-shot autoload.
    fn first_load_pending(&self, label: &str, attempted: bool, empty: bool) -> bool {
        empty
            && self.is_live()
            && (self.request_pending(label) || (!attempted && self.has_pending_work()))
    }

    /// Fresh Home data is on its way (session restoring/refreshing, or a
    /// dashboard refresh queued/in flight). Home decides whether it has anything
    /// worth showing meanwhile; an earlier week's cached schedule is not.
    pub fn home_loading(&self) -> bool {
        let session_starting = self.auto_login.restoring
            || self.auto_login.refreshing
            || self.auto_login.is_warming()
            || (self.sso.pending && self.auto_login.attempted && !self.session.logged_in);
        if session_starting {
            return true;
        }
        self.is_live()
            && (self.request_pending(HOME_REFRESH_LABEL)
                || (self.session.logged_in
                    && self.session.live_enabled
                    && self.last_error.is_none()
                    && (!self.home_auto_loaded || self.resume_refresh_pending)))
    }

    /// The module list is empty and its first load is outstanding.
    pub fn modules_loading(&self) -> bool {
        self.first_load_pending(
            MODULE_LIST_LABEL,
            self.modules_auto_loaded,
            self.view.modules.is_empty(),
        )
    }

    /// Exam results are empty and their first load is outstanding.
    pub fn exams_loading(&self) -> bool {
        self.first_load_pending(
            EXAM_RESULTS_LABEL,
            self.exams_auto_loaded,
            self.view.exam.modules.is_empty(),
        )
    }

    /// Per-frame idle health poll. Runs only while a live session exists and is
    /// logged in; the roles call is dispatched directly (not through
    /// `typed_request`) so a ping never changes the user-visible status line.
    pub fn poll_session_health(&mut self) {
        self.poll_session_health_at(Instant::now());
    }

    fn poll_session_health_at(&mut self, now: Instant) {
        self.poll_session_health_clock(now, SystemTime::now());
    }

    fn poll_session_health_clock(&mut self, now: Instant, wall: SystemTime) {
        self.session_health.observe_frame(now, wall);
        if !self.session.logged_in
            || !self.session.live_enabled
            || !self.is_live()
            || self.sso.pending
            || self.auto_login.refreshing
        {
            return;
        }
        if !self.session_health.due(now) {
            return;
        }
        // A user request in flight already proves the session is being used;
        // do not queue a second network call behind it. The next frame retries.
        if self.has_pending_work() {
            return;
        }
        self.session_health.started(now);
        self.log
            .push("→ Session health check [moduleservices/roles]".to_owned());
        let id = self
            .worker
            .typed(TypedOp::SessionRoles, SESSION_HEALTH_LABEL);
        self.track_call(id, SESSION_HEALTH_LABEL);
    }

    /// Delay until the next idle check, for `ctx.request_repaint_after`. `None`
    /// when not in a live logged-in session, or while a check is outstanding
    /// (the pending repaint already keeps the loop awake).
    pub fn session_health_repaint_after(&self) -> Option<Duration> {
        if !self.session.logged_in || !self.session.live_enabled || self.sso.pending {
            return None;
        }
        self.session_health.repaint_after(Instant::now())
    }

    /// Android `onResume` hook. Refreshes the whole app, deferred until any
    /// in-flight worker call finishes, so a resume racing a scan or reply
    /// still refreshes instead of being dropped.
    pub fn on_app_resume(&mut self) {
        if self.session.logged_in {
            self.resume_refresh_pending = true;
            self.home_status.reset_polls();
        }
    }

    /// App-wide data refresh, called by the shell every frame. Loads the
    /// shared dashboard (schedule, reminder, card) once per live session and
    /// refreshes it after a resume or on the timer, whichever screen is showing.
    pub fn poll_app_refresh(&mut self) {
        if !self.session.logged_in || !self.session.live_enabled || !self.is_live() {
            self.last_data_refresh = None;
            return;
        }
        if self.sso.pending || self.auto_login.refreshing || self.auto_login.restoring {
            return;
        }
        let now = Instant::now();
        // Start the timer from the first frame after data was loaded elsewhere
        // (the sign-in path dispatches its own Home refresh) to avoid a duplicate.
        let last = *self.last_data_refresh.get_or_insert(now);
        let first_load = !self.home_auto_loaded;
        let due = first_load
            || self.resume_refresh_pending
            || now.duration_since(last) >= DATA_REFRESH_INTERVAL;
        if !due || self.has_pending_work() {
            return;
        }
        self.home_auto_loaded = true;
        self.last_data_refresh = Some(now);
        self.resume_refresh_pending = false;
        self.typed_request(TypedOp::HomeRefresh, HOME_REFRESH_LABEL);
    }

    /// Shared one-shot card/profile load used by Home, More and eCard. A card
    /// with the student name and a session-proven barcode satisfies the guard;
    /// otherwise CardInfo is requested at most once per live session.
    pub fn ensure_card(&mut self) -> bool {
        if !self.session.logged_in || !self.is_live() {
            return false;
        }
        let identity = barcode_identity(&self.view.student.id, &self.view.student.number);
        let owner_matches = self.barcode.as_ref().is_some_and(|barcode| {
            barcode_owner_matches(barcode.owner.as_deref(), identity.as_deref())
        });
        if !self.view.student.name.is_empty()
            && self.barcode_proven
            && self.barcode.is_some()
            && owner_matches
        {
            self.card_auto_loaded = true;
            return false;
        }
        if self.card_auto_loaded || self.has_pending_work() {
            return false;
        }
        self.card_auto_loaded = true;
        self.typed_request(TypedOp::CardInfo, CARD_INFO_LABEL)
    }

    fn can_auto_load(&self, attempted: bool, empty: bool) -> bool {
        self.is_live() && empty && !attempted && !self.has_pending_work()
    }

    /// Load the Home dashboard once per live session. HomeRefresh already
    /// carries the schedule, reminder and card, so a later screen entry does
    /// not repeat it just because the server returned an empty schedule.
    pub fn auto_load_home(&mut self) -> bool {
        if !self.can_auto_load(self.home_auto_loaded, self.view.classes.is_empty()) {
            return false;
        }
        self.home_auto_loaded = true;
        self.typed_request(TypedOp::HomeRefresh, HOME_REFRESH_LABEL)
    }

    /// Timetable shares Home's schedule rows; load it once when Home has not.
    pub fn auto_load_timetable(&mut self) -> bool {
        if !self.can_auto_load(self.timetable_auto_loaded, self.view.classes.is_empty()) {
            return false;
        }
        self.timetable_auto_loaded = true;
        self.typed_request(TypedOp::UserSchedule, TIMETABLE_SCHEDULE_LABEL)
    }

    /// Load OAL classes for the main week board once per live session. Runs
    /// even when the schedule is already populated, independent of the CT/Exam
    /// panel; failure is quiet so the board keeps working.
    pub fn auto_load_oal(&mut self) -> bool {
        if !self.is_live() || !self.session.live_enabled || self.oal_auto_loaded || self.oal_loading
        {
            return false;
        }
        self.oal_auto_loaded = true;
        self.oal_loading = true;
        let label = OAL_CLASSES_LABEL;
        self.log.push(format!("→ {label} [typed core call]"));
        let id = self.worker.typed(TypedOp::OalClasses, label);
        self.pending.insert(
            id,
            PendingCall {
                label: label.to_owned(),
                started: Instant::now(),
                budget: apprewrite_core::error::REQUEST_TIMEOUT + REPLY_WATCHDOG_SLACK,
                mc: false,
                class_details_key: None,
                timetable_tests: false,
                oal_classes: true,
            },
        );
        true
    }

    /// Show the Timetable tab. The CT & Exam list keeps its cached result
    /// while hidden, so switching back does not repeat the read.
    pub fn show_timetable_tab(&mut self) {
        self.timetable_tests_open = false;
    }

    /// Show the CT & Exam tab. The first open dispatches the single tests
    /// read; later opens reuse the cached outcome.
    pub fn show_timetable_tests(&mut self) {
        self.timetable_tests_open = true;
        self.ensure_timetable_tests();
    }

    /// Manual retry from the panel's inline error. A retry is the only path
    /// that re-requests without a new session.
    pub fn retry_timetable_tests(&mut self) {
        if !self.timetable_tests_open || self.timetable_tests_loading {
            return;
        }
        self.timetable_tests = None;
        self.timetable_tests_error = None;
        self.timetable_tests_requested = false;
        self.request_timetable_tests();
    }

    fn reset_timetable_tests(&mut self) {
        self.timetable_tests_open = false;
        self.timetable_tests_loading = false;
        self.timetable_tests_error = None;
        self.timetable_tests = None;
        self.timetable_tests_requested = false;
    }

    fn reset_oal_classes(&mut self) {
        self.oal_auto_loaded = false;
        self.oal_loading = false;
    }

    fn ensure_timetable_tests(&mut self) {
        if self.timetable_tests_requested
            || self.timetable_tests_loading
            || self.timetable_tests.is_some()
        {
            return;
        }
        self.request_timetable_tests();
    }

    fn request_timetable_tests(&mut self) {
        if self.timetable_tests_loading {
            return;
        }
        self.timetable_tests_requested = true;
        self.timetable_tests_error = None;
        if !self.is_live() || !self.session.live_enabled {
            self.timetable_tests_error = Some("Sign in to load CT and exam schedules.".to_owned());
            return;
        }
        self.timetable_tests_loading = true;
        let label = "CT & Exam";
        self.log.push(format!("→ {label} [typed core call]"));
        let id = self.worker.typed(TypedOp::TimetableTests, label);
        self.pending.insert(
            id,
            PendingCall {
                label: label.to_owned(),
                started: Instant::now(),
                budget: apprewrite_core::error::REQUEST_TIMEOUT + REPLY_WATCHDOG_SLACK,
                mc: false,
                class_details_key: None,
                timetable_tests: true,
                oal_classes: false,
            },
        );
    }

    /// Only the week the board is showing can duplicate a panel row. The live
    /// schedule is semester-wide, so using every class would hide next week's
    /// CT/exam behind a class that is not visible yet.
    fn visible_board_slots(&self) -> HashSet<apprewrite_api::model::BoardSlot> {
        let today = Local::now().date_naive();
        let weekday = today.weekday().num_days_from_monday();
        let projection = if weekday >= 5 {
            today + chrono::Duration::days(i64::from(7 - weekday))
        } else {
            today
        };
        let monday = projection
            - chrono::Duration::days(i64::from(projection.weekday().num_days_from_monday()));
        let friday = monday + chrono::Duration::days(4);
        self.view
            .classes
            .iter()
            .filter(|class| class.date >= monday && class.date <= friday)
            .map(|class| class.board_slot())
            .collect()
    }

    /// Drop panel rows whose key now appears on the main week board. The
    /// board always wins, including when a schedule reply arrives after the
    /// tests reply.
    fn remove_panel_board_duplicates(&mut self) {
        let board_keys = self.visible_board_slots();
        if let Some(tests) = self.timetable_tests.as_mut() {
            tests.remove_board_duplicates(&board_keys);
        }
    }

    pub fn auto_load_exams(&mut self) -> bool {
        if !self.can_auto_load(self.exams_auto_loaded, self.view.exam.modules.is_empty()) {
            return false;
        }
        self.exams_auto_loaded = true;
        self.typed_request(
            TypedOp::ExamResults {
                career: String::new(),
            },
            EXAM_RESULTS_LABEL,
        )
    }

    pub fn auto_load_balance(&mut self) -> bool {
        if !self.can_auto_load(self.balance_auto_loaded, self.view.balance_total.is_empty()) {
            return false;
        }
        self.balance_auto_loaded = true;
        self.typed_request(TypedOp::Balance, BALANCE_LABEL)
    }

    /// Load the module list and term period once per live session when the
    /// Modules screen is empty; the guard is set before dispatch.
    pub fn auto_load_modules(&mut self) -> bool {
        if !self.can_auto_load(self.modules_auto_loaded, self.view.modules.is_empty()) {
            return false;
        }
        self.modules_auto_loaded = true;
        self.refresh_current_screen();
        true
    }

    /// Load the notification page and block check once per live session when
    /// notifications are empty and not server-blocked.
    pub fn auto_load_notifications(&mut self) -> bool {
        let empty = self.view.notifications.is_empty() && !self.view.notifications_blocked;
        if !self.can_auto_load(self.notifications_auto_loaded, empty) {
            return false;
        }
        self.notifications_auto_loaded = true;
        self.refresh_current_screen();
        true
    }

    /// Re-arm the one-shot autoload that produced a terminally failed request.
    /// Only an error re-arms; a successful reply (even empty) keeps the guard.
    /// The next frame's autoload can then retry a transient failure.
    fn rearm_autoload(&mut self, label: &str) {
        if label == HOME_REFRESH_LABEL {
            self.home_auto_loaded = false;
        } else if label == TIMETABLE_SCHEDULE_LABEL {
            self.timetable_auto_loaded = false;
        } else if label == MODULE_LIST_LABEL {
            self.modules_auto_loaded = false;
        } else if label == EXAM_RESULTS_LABEL {
            self.exams_auto_loaded = false;
        } else if label == BALANCE_LABEL {
            self.balance_auto_loaded = false;
        } else if label == NOTIFICATION_PAGE_LABEL {
            // The block check shares this autoload and carries no guard;
            // re-arming retries both. A successful empty page reply keeps the guard.
            self.notifications_auto_loaded = false;
        } else if label == CARD_INFO_LABEL {
            self.card_auto_loaded = false;
        } else if label == OAL_CLASSES_LABEL {
            self.oal_auto_loaded = false;
        } else if let Some(module_id) = label.strip_prefix(MODULE_ATTENDANCE_LABEL_PREFIX) {
            if self.module_attendance_loaded.as_deref() == Some(module_id) {
                self.module_attendance_loaded = None;
            }
        }
    }

    /// One expired-session decision point for the idle ping and ordinary
    /// requests. Each expiry gets one automatic WebView round-trip, re-armed by
    /// healthy session proof, a new sign-in, or the backoff after an inconclusive
    /// refresh; a refreshed session rejected before healthy proof stays inconclusive.
    fn on_session_expired(&mut self, source: &str) {
        self.last_error = None;
        if self.auto_login.may_refresh() {
            self.log.push(format!(
                "→ Session expired ({source}): starting an automatic refresh"
            ));
            self.status = SESSION_EXPIRED_REFRESHING.to_owned();
            self.login.message = SESSION_EXPIRED_REFRESHING.to_owned();
            self.start_auto_refresh();
        } else if self.auto_login.refreshing {
            // A refresh is already running; keep its progress message.
            self.log.push(format!(
                "→ Session expired ({source}): refresh already in progress"
            ));
        } else if self.auto_login.refresh_unconfirmed {
            // The adopted cookie never authenticated (for example it was taken
            // before the sign-in finished). Retry after the backoff instead of
            // spending the budget for the rest of the process.
            self.auto_login.refresh_unconfirmed = false;
            self.log.push(format!(
                "→ Session expired ({source}): refreshed session rejected"
            ));
            self.refresh_inconclusive(Instant::now());
            self.status = SESSION_EXPIRED_ACTION.to_owned();
            self.login.message = SESSION_EXPIRED_ACTION.to_owned();
            self.notice_session_expired();
        } else {
            let now = Instant::now();
            match self.auto_login.refresh_retry_after {
                Some(after) if self.auto_login.enabled && self.session.logged_in => {
                    // A completed health check rescheduled itself a full
                    // interval out; keep the pending retry on time.
                    let wait = after.saturating_duration_since(now);
                    self.session_health.due_within(now, wait);
                    self.log.push(format!(
                        "→ Session expired ({source}): automatic refresh retrying in {} s",
                        wait.as_secs()
                    ));
                }
                _ => self.log.push(format!(
                    "→ Session expired ({source}): automatic refresh unavailable"
                )),
            }
            self.status = SESSION_EXPIRED_ACTION.to_owned();
            self.login.message = SESSION_EXPIRED_ACTION.to_owned();
            self.notice_session_expired();
        }
    }

    /// The status line is diagnostics-only and the login message is only on
    /// the Login screen, so an expired live session also gets a visible notice.
    fn notice_session_expired(&mut self) {
        if self.session.logged_in {
            self.view.notice(format!(
                "{SESSION_EXPIRED_ACTION} Retrying automatically, or use More → Sign out, \
                 then “Sign in with Microsoft”."
            ));
        }
    }

    /// End a refresh with no verdict and schedule the retry: the session
    /// health check that comes due re-detects the expiry and refreshes again.
    fn refresh_inconclusive(&mut self, now: Instant) {
        if let Some(started) = self.auto_login.refresh_started {
            let took = now.saturating_duration_since(started);
            self.auto_login.last_refresh = Some(RefreshTiming {
                succeeded: false,
                took,
            });
            self.log.push(format!(
                "Auto refresh: no verdict after {:.1} s",
                took.as_secs_f32()
            ));
        }
        let delay = self.auto_login.refresh_inconclusive(now);
        if self.session.logged_in {
            self.session_health.due_within(now, delay);
            self.log.push(format!(
                "Auto refresh: no verdict; retrying in {} s",
                delay.as_secs()
            ));
        }
    }

    /// Refresh the active screen without exposing transport operations to the UI.
    pub fn refresh_current_screen(&mut self) {
        if !self.session.logged_in {
            self.status = "Sign in to load live data.".to_owned();
            return;
        }
        match self.screen.clone() {
            Screen::Home => {
                self.typed_request(TypedOp::HomeRefresh, HOME_REFRESH_LABEL);
                // A manual refresh should also pick up admin-site check-ins
                // instead of waiting for the 15-minute status recheck.
                self.refresh_home_status();
            }
            Screen::Timetable => {
                self.typed_request(TypedOp::UserSchedule, TIMETABLE_SCHEDULE_LABEL);
                // The CT & Exam panel is part of this screen. A manual refresh
                // must re-check it instead of reusing an empty/not-released
                // outcome fetched before the school published the schedule.
                self.retry_timetable_tests();
            }
            Screen::Attendance => {
                // Attendance shares Home's schedule and rechecks both absent
                // and unmarked classes that have already started today.
                self.typed_request(TypedOp::HomeRefresh, HOME_REFRESH_LABEL);
                self.refresh_home_status();
            }
            Screen::Modules => {
                self.typed_request(TypedOp::ModuleList, MODULE_LIST_LABEL);
                self.typed_request(TypedOp::TermPeriod, "Term period");
            }
            Screen::ModuleClasses(module_id) => {
                self.typed_request(TypedOp::ModuleList, MODULE_LIST_LABEL);
                self.module_attendance_loaded = None;
                self.load_module_attendance(&module_id);
            }
            Screen::Notifications | Screen::NotificationDetail(_) => {
                self.request_notification_page(self.notifications.page_size);
                self.typed_request(TypedOp::NotificationBlock, "Notification block check");
            }
            Screen::Exams => {
                self.typed_request(
                    TypedOp::ExamResults {
                        career: String::new(),
                    },
                    EXAM_RESULTS_LABEL,
                );
            }
            Screen::Balance => {
                self.typed_request(TypedOp::Balance, BALANCE_LABEL);
            }
            Screen::ECard | Screen::More => {
                self.typed_request(TypedOp::CardInfo, CARD_INFO_LABEL);
            }
            Screen::McList => {
                self.load_mc_list();
            }
            Screen::McSubmit => {
                self.load_mc_options();
            }
            _ => {
                self.status = "No live data is defined for this screen.".to_owned();
            }
        }
    }

    /// Number of notifications currently shown by the paged list.
    pub fn notification_page_size(&self) -> usize {
        self.notifications.page_size
    }

    /// Whether the user acknowledged this notification in the current session.
    pub fn is_notification_acknowledged(&self, id: i64) -> bool {
        self.notifications.acknowledged.contains(&id)
    }

    /// Selected quick-poll option, defaulting to the first option.
    pub fn poll_choice(&self, notification_id: i64, question_id: i64) -> usize {
        *self
            .notifications
            .poll_choice
            .get(&(notification_id, question_id))
            .unwrap_or(&0)
    }

    /// Record a quick-poll selection without sending it yet.
    pub fn set_poll_choice(&mut self, notification_id: i64, question_id: i64, choice: usize) {
        self.notifications
            .poll_choice
            .insert((notification_id, question_id), choice);
    }

    /// Inline status for the quick-poll submission path.
    pub fn poll_status(&self) -> &str {
        &self.notifications.poll_status
    }

    pub fn request_notification_page(&mut self, max: usize) -> bool {
        self.typed_request(
            TypedOp::Notifications { max: max as i64 },
            NOTIFICATION_PAGE_LABEL,
        )
    }

    pub fn load_more_notifications(&mut self, total: usize) -> bool {
        self.notifications.page_size = (self.notifications.page_size + 2).min(total);
        self.request_notification_page(self.notifications.page_size)
    }

    pub fn request_notification_detail(&mut self, id: i64) -> bool {
        self.typed_request(
            TypedOp::NotificationDetail { id },
            format!("Notification detail {id}"),
        )
    }

    /// Request a quick-poll detail only if it has not been fetched already.
    /// Screens use this instead of inspecting the poll cache directly.
    pub fn ensure_notification_detail(&mut self, id: i64) -> bool {
        if self.poll_details.contains_key(&id) {
            return false;
        }
        self.request_notification_detail(id)
    }

    pub fn acknowledge_notification(&mut self, id: i64) -> bool {
        self.notifications.acknowledged.insert(id);
        self.typed_request(
            TypedOp::AcknowledgeNotification { id },
            "Acknowledge notification",
        )
    }

    /// Current local biometric-sign-in draft.
    pub fn biometrics_enabled(&self) -> bool {
        self.biometrics_enabled
    }

    /// Update the local biometric draft without dispatching. The Apply button
    /// uses [`Self::set_biometrics_enabled`] to send it.
    pub fn set_biometrics_draft(&mut self, enable: bool) {
        self.biometrics_enabled = enable;
    }

    pub fn set_biometrics_enabled(&mut self, enable: bool) -> bool {
        self.biometrics_enabled = enable;
        self.typed_request(
            TypedOp::ToggleBiometrics {
                device_id: "rust-device".to_owned(),
                enable,
            },
            "Toggle biometrics",
        )
    }

    pub fn request_module_manifest(&mut self) -> bool {
        self.raw_request(
            "moduleservices/moduleinfo?cached",
            RawKind::Manifest,
            "Module manifest",
            Value::Null,
            Map::new(),
        )
    }

    pub fn module_manifest_summary(&self) -> Option<String> {
        self.live("Module manifest").map(|value| {
            format!(
                "Manifest received: {}",
                value.to_string().chars().take(90).collect::<String>()
            )
        })
    }

    pub fn storage_info(&self) -> apprewrite_api::StorageInfo {
        apprewrite_api::StorageInfo {
            path: self.storage.path.clone(),
            directory: self.storage.directory.clone(),
            error: self.storage.error.clone(),
        }
    }

    /// Typed core operation — the normal path for live data.
    fn typed_request(&mut self, op: TypedOp, label: impl Into<String>) -> bool {
        if !self.guard_live() {
            return false;
        }
        let label = label.into();
        self.log.push(format!("→ {label} [typed core call]"));
        let id = self.worker.typed(op, label.clone());
        self.track_call(id, &label);
        self.status = format!("Requesting {label} …");
        true
    }

    /// RAW ESCAPE HATCH: only for actions with no typed core wrapper yet.
    fn raw_request(
        &mut self,
        action: &str,
        kind: RawKind,
        label: impl Into<String>,
        inputs: Value,
        variables: Map<String, Value>,
    ) -> bool {
        if !self.guard_live() {
            return false;
        }
        let label = label.into();
        self.log.push(format!("→ {label} [raw {action}]"));
        let id = self
            .worker
            .raw(action, kind, label.clone(), inputs, variables);
        self.track_call(id, &label);
        self.status = format!("Requesting {action} …");
        true
    }

    /// Drop every outstanding active-session call: their late replies are
    /// discarded instead of being applied to whatever session comes next.
    pub(super) fn invalidate_pending(&mut self) {
        let stale: Vec<u64> = self.pending.keys().copied().collect();
        self.timed_out_ids.extend(stale);
        self.pending.clear();
    }

    /// Defence in depth: if the worker or a transport never produces a reply,
    /// release the UI at core's request budget plus a small slack. Late
    /// replies for an expired id are dropped by `drain_replies`.
    fn expire_pending(&mut self) {
        let now = Instant::now();
        let expired: Vec<(u64, PendingCall)> = self
            .pending
            .iter()
            .filter(|(_, call)| now.duration_since(call.started) >= call.budget)
            .map(|(id, call)| (*id, call.clone()))
            .collect();
        for (id, call) in expired {
            let label = call.label;
            self.pending.remove(&id);
            self.timed_out_ids.insert(id);
            if !call.mc {
                self.rearm_autoload(&label);
            }
            let err = LiveError {
                kind: crate::live::LiveErrorKind::Timeout,
                message: format!(
                    "no reply within {} s; the request was abandoned",
                    call.budget.as_secs()
                ),
            };
            if call.mc {
                // MC state is screen-local and may contain attachment names.
                // Keep the shared log free of it; the screen shows the safe
                // recovery message.
                self.mc
                    .fail_timeout("NPGo did not answer. Check the connection and try again.");
                continue;
            }
            if let Some(key) = call.class_details_key {
                // The class sheet shows its own quiet unavailable line; a
                // teacher lookup timeout must not raise a global banner.
                self.class_details.fail(&key);
                self.home_status.class_request_failed(&key);
                self.log.push(format!(
                    "← {label} ERROR [{}] {}",
                    err.kind.label(),
                    err.message
                ));
                continue;
            }
            if label.starts_with(HOME_STATUS_LABEL_PREFIX) {
                // A background Home poll: never a banner, retried next poll.
                self.home_status.module_request_failed(&label);
                self.log.push(format!(
                    "← {label} ERROR [{}] {}",
                    err.kind.label(),
                    err.message
                ));
                continue;
            }
            if call.timetable_tests {
                // The panel owns its spinner and retry; a timeout must not
                // raise the global banner while the week board stays usable.
                self.timetable_tests_loading = false;
                self.timetable_tests_error = Some(err.message.clone());
                self.log.push(format!(
                    "← {label} ERROR [{}] {}",
                    err.kind.label(),
                    err.message
                ));
                continue;
            }
            if call.oal_classes {
                // OAL is additive: a timeout leaves the IPL board untouched
                // and is only recorded in the event log.
                self.oal_loading = false;
                self.log.push(format!(
                    "← {label} ERROR [{}] {}",
                    err.kind.label(),
                    err.message
                ));
                continue;
            }
            self.handle_error(&label, err);
        }
    }

    fn handle_error(&mut self, label: &str, err: LiveError) {
        if label == LOGIN_URL_LABEL {
            // Internal refresh step: a failed or timed-out mint just loads the
            // NPGo page, exactly as a refresh without the experimental path.
            self.log.push(format!(
                "← {label} ERROR [{}] {}",
                err.kind.label(),
                err.message
            ));
            self.fallback_refresh_url("the SAML entry URL request failed");
            return;
        }
        if label == SIGN_OUT_LABEL {
            // Log only: a failed server teardown must not block the login
            // screen with a visible login error.
            self.log.push(format!(
                "← {label} ERROR [{}] {}",
                err.kind.label(),
                err.message
            ));
            return;
        }
        if self.handle_attendance_error(label, &err) {
            return;
        }
        // A stale/roleless session is mapped to one clear message so the raw
        // server exception never reaches Home/More through the error banner.
        let session_role_error = self.session.logged_in && is_session_expired_error(&err.message);
        // A failed idle ping is diagnostic only: it must not raise a banner or
        // look like user-visible progress. Retry on the short health interval,
        // except when the server positively reports that the session expired.
        if label == SESSION_HEALTH_LABEL {
            self.session_health.finished(Instant::now(), false);
            self.log.push(format!(
                "← {label} ERROR [{}] {}",
                err.kind.label(),
                err.message
            ));
            if session_role_error {
                self.on_session_expired(label);
            }
            return;
        }
        // A failed leg ends the flow; the worker drops its client. Keep the
        // cookie names sent on the finish leg for the Diagnostics event log
        // (GetToken failures are diagnosed from which WebView cookies reached
        // the server). No values are ever captured or logged.
        let sent_cookies = if label == SSO_FINISH_LABEL || label == ADOPT_WEB_SESSION_LABEL {
            format!(" cookies sent={}", self.sso.cookie_names)
        } else {
            String::new()
        };
        let was_refreshing = self.auto_login.refreshing;
        let was_restoring = self.auto_login.restoring;
        if label == ADOPT_WEB_SESSION_LABEL {
            // The WebView closed synchronously when it handed over the cookies.
            // End the pending flow so the native Login screen is usable again.
            self.auto_login.restoring = false;
            self.auto_login.refreshing = false;
            self.sso = SsoState::default();
            apprewrite_platform::clear_web_session();
        } else if label == SSO_BEGIN_LABEL || label == SSO_FINISH_LABEL {
            self.sso = SsoState::default();
            apprewrite_platform::clear_sso_callback();
        }
        self.log.push(format!(
            "← {label} ERROR [{}] {}{}",
            err.kind.label(),
            err.message,
            sent_cookies
        ));
        if label == ADOPT_WEB_SESSION_LABEL {
            if let Some(key) = self.switching_to.take() {
                // A switch never falls back to a hidden Microsoft refresh: that
                // could silently sign in whichever account the IdP has cached.
                let name = self
                    .accounts
                    .find(&key)
                    .map(|record| record.label().to_owned())
                    .unwrap_or_else(|| crate::accounts::ACCOUNT_LABEL_FALLBACK.to_owned());
                // Only a header the server or the client positively rejects is
                // dropped; a timeout keeps it so the switch can be retried.
                let rejected = is_session_expired_error(&err.message)
                    || err.message.contains("no nr2Users session cookie");
                let message = if rejected {
                    self.forget_account_session(&key);
                    format!("The saved session for {name} has expired. Sign in again.")
                } else {
                    format!(
                        "Could not switch to {name} ({} error). Try again.",
                        err.kind.label()
                    )
                };
                self.status = message.clone();
                self.login.message = message.clone();
                self.view.notice(message);
                self.last_error = None;
                return;
            }
        }
        if session_role_error {
            self.session_health.finished(Instant::now(), false);
            self.on_session_expired(label);
            return;
        }
        if label == ADOPT_WEB_SESSION_LABEL {
            if was_refreshing {
                // The silent round-trip ended without a usable session: give
                // the actionable manual instruction, not raw server text.
                self.refresh_inconclusive(Instant::now());
                self.status = SESSION_EXPIRED_ACTION.to_owned();
                self.login.message = SESSION_EXPIRED_ACTION.to_owned();
                self.last_error = None;
                self.notice_session_expired();
                return;
            } else if was_restoring && self.launch_refresh_allowed() {
                // The stored cookie was stale: get a fresh one in the background.
                self.log
                    .push("Adopt web session: stored session rejected; refreshing".to_owned());
                self.last_error = None;
                self.start_launch_refresh();
                return;
            } else {
                self.status = format!("Web sign-in failed: {}", err.message);
                self.view.notice(format!(
                    "Could not adopt the signed-in web session: {}",
                    err.message
                ));
            }
        } else {
            self.status = format!("{label} failed: {}", err.message);
            // Unverified contracts and timeouts are both actionable: show them
            // as a notice so a slow/failed Home call never looks like progress.
            if matches!(
                err.kind,
                crate::live::LiveErrorKind::Unverified | crate::live::LiveErrorKind::Timeout
            ) {
                self.view.notice(format!("{label}: {}", err.message));
            }
        }
        self.last_error = Some(err);
    }

    pub fn drain_replies(&mut self) {
        self.expire_pending();
        for reply in self.worker.poll() {
            if reply.label == crate::mc::LABEL {
                self.apply_mc_reply(reply);
                continue;
            }
            if self.timed_out_ids.remove(&reply.id) {
                continue;
            }
            if self.linked.owns(reply.id) {
                // Not this session's request: never applied to it.
                self.apply_linked_reply(reply);
                continue;
            }
            let pending = self.pending.remove(&reply.id);
            let class_details_key = pending
                .as_ref()
                .and_then(|call| call.class_details_key.clone());
            let timetable_tests = pending.as_ref().is_some_and(|call| call.timetable_tests);
            let oal_classes = pending.as_ref().is_some_and(|call| call.oal_classes);
            let home_status = reply.label.starts_with(HOME_STATUS_LABEL_PREFIX);
            let result = reply.result;
            if reply.label == LOGIN_URL_LABEL {
                // Internal refresh step: no status line and no banner. A stale
                // id is ignored by `apply_login_url`.
                self.apply_login_url(reply.id, result);
                continue;
            }
            if let Err(err) = &result {
                // A terminal failure leaves the screen empty; re-arm the guard
                // that suppressed the next autoload. Success (including an
                // empty reply) keeps it set. A rejected session is not retried
                // per frame: the next session entry re-arms every autoload.
                if !(self.session.logged_in && is_session_expired_error(&err.message)) {
                    self.rearm_autoload(&reply.label);
                }
            }
            match result {
                // Server sign-out is best effort. The local sign-out has
                // already happened: never restore live state or an error.
                Ok(ReplyPayload::LoggedOut) => {
                    self.log.push(format!("← {} OK", reply.label));
                }
                Ok(ReplyPayload::Typed(value)) if reply.label == SESSION_HEALTH_LABEL => {
                    // Background health is never user-visible progress: keep
                    // both the current status and any unrelated error intact.
                    self.log.push(format!("← {} OK", reply.label));
                    self.apply_typed(&reply.label, *value);
                }
                Ok(payload) if class_details_key.is_some() => {
                    // Teacher contact is sheet-local: never overwrite the
                    // status line or clear an unrelated error for it.
                    self.log.push(format!("← {} OK", reply.label));
                    if let ReplyPayload::Typed(value) = payload {
                        self.apply_typed(&reply.label, *value);
                    }
                }
                Ok(payload) if timetable_tests => {
                    // The tests panel is panel-local, just like the teacher
                    // sheet: the week board's status is left untouched.
                    self.log.push(format!("← {} OK", reply.label));
                    self.timetable_tests_loading = false;
                    if let ReplyPayload::Typed(value) = payload {
                        self.apply_typed(&reply.label, *value);
                    }
                }
                Ok(payload) if oal_classes => {
                    // OAL augments the board quietly and never claims the
                    // global status line.
                    self.log.push(format!("← {} OK", reply.label));
                    self.oal_loading = false;
                    if let ReplyPayload::Typed(value) = payload {
                        self.apply_typed(&reply.label, *value);
                    }
                }
                Ok(payload) if home_status => {
                    // Background Home poll: colours only, never the status
                    // line or an unrelated error.
                    self.log.push(format!("← {} OK", reply.label));
                    if let ReplyPayload::Typed(value) = payload {
                        self.apply_typed(&reply.label, *value);
                    }
                }
                Ok(payload) => {
                    self.log.push(format!("← {} OK", reply.label));
                    self.status = format!("{}: OK", reply.label);
                    self.last_error = None;
                    match payload {
                        ReplyPayload::Typed(value) => self.apply_typed(&reply.label, *value),
                        ReplyPayload::Raw(value) => {
                            self.live_data.insert(reply.label, value);
                        }
                        ReplyPayload::Sso(value) => self.apply_sso(value),
                        ReplyPayload::LoggedOut => {} // handled above
                    }
                }
                Err(err) if class_details_key.is_some() => {
                    if let Some(key) = class_details_key.as_deref() {
                        self.class_details.fail(key);
                        self.home_status.class_request_failed(key);
                    }
                    self.log.push(format!(
                        "← {} ERROR [{}] {}",
                        reply.label,
                        err.kind.label(),
                        err.message
                    ));
                }
                Err(err) if timetable_tests => {
                    self.timetable_tests_loading = false;
                    self.timetable_tests_error = Some(err.message.clone());
                    self.log.push(format!(
                        "← {} ERROR [{}] {}",
                        reply.label,
                        err.kind.label(),
                        err.message
                    ));
                }
                Err(err) if oal_classes => {
                    // A failed OAL read is diagnostic only: the class board
                    // must remain exactly as it was.
                    self.oal_loading = false;
                    self.log.push(format!(
                        "← {} ERROR [{}] {}",
                        reply.label,
                        err.kind.label(),
                        err.message
                    ));
                }
                Err(err) if home_status && !is_session_expired_error(&err.message) => {
                    // A background Home poll never raises the banner; the
                    // pills keep their last known colour until the next poll.
                    self.home_status.module_request_failed(&reply.label);
                    self.log.push(format!(
                        "← {} ERROR [{}] {}",
                        reply.label,
                        err.kind.label(),
                        err.message
                    ));
                }
                Err(err) => {
                    if home_status {
                        self.home_status.module_request_failed(&reply.label);
                    }
                    self.handle_error(&reply.label, err);
                }
            }
        }
    }

    pub fn configure_live(&mut self) {
        self.worker.configure(
            &self.session.base_url,
            &self.session.cookie,
            &self.session.csrf,
        );
        self.log
            .push("Live client configured (no request sent)".to_owned());
    }

    /// Store manual import credentials and validate them. The login screen must
    /// not write session fields directly, so this is the single command.
    pub fn import_manual_credentials(&mut self, cookie: &str, csrf: &str) -> bool {
        self.session.cookie = cookie.to_owned();
        self.session.csrf = csrf.to_owned();
        self.import_session()
    }

    /// Development session import: validate with roles + Home schedule rather
    /// than the Common.UserInfo block aggregate the server rejects. On success
    /// the worker returns a `HomeRefresh` payload and this state enters live.
    pub fn import_session(&mut self) -> bool {
        if !self.guard_live() {
            return false;
        }
        if self.session.cookie.trim().is_empty() {
            self.login.message = "Paste the authenticated cookie header first.".to_owned();
            return false;
        }
        self.configure_live();
        self.session_cookies = self.session.cookie.trim().to_owned();
        let id = self
            .worker
            .typed(TypedOp::ImportSession, "Validate session");
        self.track_call(id, "Validate session");
        self.login.message = "Session validation requested.".to_owned();
        self.status = "Validating imported session…".to_owned();
        true
    }

    /// Start the server-brokered Microsoft flow. Never reached while live
    /// network is disabled (the login screen also hides the button).
    pub fn begin_sso(&mut self) -> bool {
        if !self.guard_live() {
            return false;
        }
        if self.sso.pending {
            self.login.message = "Microsoft sign-in is already in progress.".to_owned();
            return false;
        }
        self.abort_linked_refresh();
        self.sso.pending = true;
        self.sso.finish_dispatched = false;
        self.log
            .push("→ Begin Microsoft SSO [core client]".to_owned());
        let id = self.worker.sso(
            SsoOp::BeginSso {
                base: self.session.base_url.trim().to_owned(),
            },
            SSO_BEGIN_LABEL,
        );
        self.track_call(id, SSO_BEGIN_LABEL);
        self.login.message = "Requesting Microsoft sign-in URL…".to_owned();
        self.status = "Requesting Microsoft sign-in URL…".to_owned();
        true
    }

    /// Open the in-app WebView at the NPGo site root. The user completes
    /// "Login with email"; Microsoft returns to the dashboard with an
    /// authenticated `nr2Users` cookie. No server-minted authorize URL is used.
    pub fn open_web_login(&mut self) -> bool {
        if !self.guard_live() {
            return false;
        }
        if self.sso.pending {
            self.login.message = "Microsoft sign-in is already in progress.".to_owned();
            return false;
        }
        self.abort_linked_refresh();
        // The jar holds Microsoft cookies for the account being signed in to
        // (none for a new one), never those of an account used earlier.
        self.restore_active_identity("Web sign-in");
        self.sso.pending = true;
        self.sso.finish_dispatched = false;
        self.sso.web_session_dispatched = false;
        apprewrite_platform::clear_web_session();
        apprewrite_platform::clear_sso_callback();
        self.log
            .push("→ Open NPGo web sign-in [site root]".to_owned());
        let url = if self.session.base_url.trim().is_empty() {
            apprewrite_core::PRODUCTION_BASE.to_owned()
        } else {
            self.session.base_url.trim().to_owned()
        };
        match apprewrite_platform::open_sso_auto(
            &url,
            false,
            self.settings.webview_rendering.as_extra(),
        ) {
            Ok(()) => {
                self.login.message = "Complete “Login with email” in the in-app window. \
                    The signed-in session is adopted automatically; you can also press \
                    “Finish sign-in” in the window."
                    .to_owned();
                self.status = "Waiting for “Login with email”…".to_owned();
                true
            }
            Err(err) => {
                self.view
                    .notice(format!("Could not open the sign-in window: {err}"));
                self.last_error = Some(LiveError {
                    kind: crate::live::LiveErrorKind::Network,
                    message: err,
                });
                self.cancel_sso();
                false
            }
        }
    }

    /// Launch/resume: adopt a session already stored in the WebView jar without
    /// a tap. One attempt per process; no cookie value is retained here beyond
    /// the existing adoption command. On Android the jar can be unreadable for
    /// the first frames of a cold process, so an unreadable probe is retried
    /// for a longer bounded window than a readable jar with no session.
    /// The probe itself runs on a worker thread: the frame loop never waits on
    /// the WebView cookie store.
    pub fn poll_auto_login(&mut self) {
        if !self.auto_login.enabled {
            // A probe started before sign-out must not keep repaints alive.
            self.auto_login.probe = None;
            return;
        }
        if self.auto_login.attempted
            || self.session.logged_in
            || self.sso.pending
            || self.linked.owns_webview()
        {
            // The launch attempt is settled or another WebView flow owns the
            // jar; drop any in-flight read so warming cannot outlive it.
            self.auto_login.probe = None;
            return;
        }
        // Drain an outstanding read before scheduling another; a ready result
        // is handled even when the 500 ms probe interval has not elapsed.
        if let Some(probe) = self
            .auto_login
            .probe
            .as_ref()
            .and_then(|probe| probe.try_take())
        {
            self.auto_login.probe = None;
            self.apply_auto_login_probe(probe);
            return;
        }
        if self.auto_login.probe.is_some() {
            return;
        }
        let now = Instant::now();
        self.auto_login.warmup_started.get_or_insert(now);
        let due = self
            .auto_login
            .warmup_last_probe
            .is_none_or(|last| now.duration_since(last) >= AUTO_LOGIN_PROBE_INTERVAL);
        if !due {
            return;
        }
        self.auto_login.warmup_last_probe = Some(now);
        self.auto_login.probe = Some(apprewrite_platform::start_web_session_probe());
    }

    /// Handle one completed background cookie-jar read.
    fn apply_auto_login_probe(&mut self, probe: apprewrite_platform::StoredWebSession) {
        let now = Instant::now();
        let started = self.auto_login.warmup_started.unwrap_or(now);
        match probe {
            apprewrite_platform::StoredWebSession::Found(session) => {
                self.auto_login.attempted = true;
                self.auto_login.reset_warmup();
                self.sso.pending = true;
                self.sso.finish_dispatched = false;
                self.sso.web_session_dispatched = false;
                self.auto_login.restoring = true;
                self.log
                    .push("→ Adopt web session: stored WebView session found".to_owned());
                self.status = "Restoring session…".to_owned();
                self.login.message = "Restoring session…".to_owned();
                self.adopt_web_session(&session.cookies, session.name.as_deref());
            }
            probe => {
                let note = probe.diagnostic();
                if self.auto_login.warmup_note != note {
                    self.auto_login.warmup_note = note.clone();
                    self.log.push(format!(
                        "Adopt web session: waiting for the WebView jar ({note})"
                    ));
                }
                let elapsed = now.duration_since(started);
                let readable = matches!(
                    probe,
                    apprewrite_platform::StoredWebSession::EmptyJar
                        | apprewrite_platform::StoredWebSession::CookieNames(_)
                );
                // An unreadable jar is not evidence of a missing session, so it
                // gets a longer bound before the one launch attempt is spent.
                let deadline = if readable {
                    AUTO_LOGIN_WARMUP
                } else {
                    AUTO_LOGIN_UNREADABLE_CAP
                };
                if elapsed >= deadline {
                    self.auto_login.attempted = true;
                    self.auto_login.reset_warmup();
                    if readable && self.launch_refresh_allowed() {
                        self.log.push(format!(
                            "Adopt web session: no stored session ({note}); refreshing in the background"
                        ));
                        self.start_launch_refresh();
                        return;
                    }
                    // The session was not restored and nothing else is pending;
                    // point at the visible sign-in instead of only logging.
                    self.login.message =
                        "Couldn't restore your session. Sign in to continue.".to_owned();
                    self.log.push(format!(
                        "Adopt web session: no stored session after {} s warm-up ({note})",
                        deadline.as_secs()
                    ));
                }
            }
        }
    }

    /// Launch found no usable stored session, but the user never signed out:
    /// sign in again through the hidden WebView using the Microsoft session.
    fn launch_refresh_allowed(&self) -> bool {
        self.auto_login.launch_refresh
            && self.auto_login.enabled
            && !self.session.logged_in
            && !self.auto_login.refresh_attempted
    }

    fn start_launch_refresh(&mut self) {
        self.auto_login.restoring = false;
        self.start_auto_refresh();
        if self.auto_login.refreshing {
            self.status = "Restoring session…".to_owned();
            self.login.message = "Restoring session…".to_owned();
        }
    }

    /// Put the active account's Microsoft cookie snapshot into the jar (an
    /// empty snapshot clears it). With no saved accounts at all the jar is
    /// left alone: it can only hold this install's single legacy sign-in.
    pub(super) fn restore_active_identity(&mut self, context: &str) {
        if self.accounts.accounts.is_empty() {
            return;
        }
        let identity = self
            .accounts
            .active()
            .map(|record| record.identity_cookies.clone())
            .unwrap_or_default();
        if let Err(err) = apprewrite_platform::restore_identity_cookies(&identity) {
            self.log.push(format!("{context}: {err}"));
        }
    }

    /// Start a refresh for a stale/roleless session. Restore the active
    /// account's Microsoft cookie snapshot, clear NPGo auth cookies and
    /// use the automatic WebView path to adopt the resulting session.
    fn start_auto_refresh(&mut self) {
        self.auto_login.refresh_attempted = true;
        self.auto_login.refresh_unconfirmed = false;
        self.auto_login.refreshing = true;
        self.auto_login.restoring = false;
        self.auto_login.refresh_retry_after = None;
        self.cancel_sso();
        // A cancellation queued by an earlier flow must not end this one.
        let _ = apprewrite_platform::take_sso_cancelled();
        // The identity provider must sign in this account, not whichever
        // account another refresh or sign-in left in the jar. An empty
        // snapshot clears the jar's Microsoft cookies.
        self.restore_active_identity("Auto refresh");
        self.auto_login.refresh_started = Some(Instant::now());
        // Pre-check only. The WebView-side clear (after the activity constructs
        // its WebView) is authoritative, so a race or an unavailable platform
        // read must not cancel the refresh before that point.
        match apprewrite_platform::clear_apprewrite_auth_cookies() {
            Ok(true) => {}
            Ok(false) => self
                .log
                .push("Auto refresh: pre-clear not confirmed; WebView will clear".to_owned()),
            Err(err) => self.log.push(format!(
                "Auto refresh: pre-clear unavailable ({err}); WebView will clear"
            )),
        }
        self.sso.pending = true;
        self.sso.finish_dispatched = false;
        self.sso.web_session_dispatched = false;
        apprewrite_platform::clear_web_session();
        apprewrite_platform::clear_sso_callback();
        self.status = SESSION_EXPIRED_REFRESHING.to_owned();
        self.login.message = SESSION_EXPIRED_REFRESHING.to_owned();
        // Experimental direct-SAML refresh: mint the entry URL first so the
        // WebView can skip the NPGo SPA boot. Every failure path falls back to
        // the page flow, so the attempt budget is unchanged.
        self.auto_login.refresh_url = None;
        if self.settings.direct_saml_refresh {
            self.dispatch_refresh_mint();
        } else {
            self.open_refresh_webview(apprewrite_core::PRODUCTION_BASE);
        }
    }

    /// Ask the worker for the anonymous SAML entry URL. The reply is handled in
    /// `drain_replies`; the frame loop falls back after
    /// `AUTO_REFRESH_MINT_DEADLINE`.
    fn dispatch_refresh_mint(&mut self) {
        self.log
            .push("Auto refresh: minting the SAML entry URL".to_owned());
        let id = self.worker.typed(TypedOp::LoginUrl, LOGIN_URL_LABEL);
        self.track_call(id, LOGIN_URL_LABEL);
        self.auto_login.mint_id = Some(id);
        self.auto_login.mint_started = Some(Instant::now());
    }

    /// Release the outstanding mint, if any, so a late reply cannot start a
    /// WebView after this refresh ended or was replaced.
    fn clear_refresh_mint(&mut self) {
        if let Some(id) = self.auto_login.mint_id.take() {
            self.pending.remove(&id);
        }
        self.auto_login.mint_started = None;
    }

    /// Per-frame: the mint is only worth waiting for briefly. After the
    /// deadline the refresh loads the NPGo page instead of stalling.
    fn poll_refresh_mint(&mut self, now: Instant) {
        let due = self.auto_login.mint_started.is_some_and(|started| {
            now.saturating_duration_since(started) >= AUTO_REFRESH_MINT_DEADLINE
        });
        if due {
            self.fallback_refresh_url("the SAML entry URL did not arrive in time");
        }
    }

    /// Continue the refresh through the original NPGo page and its sign-in
    /// button. A no-op once the mint has already been settled.
    fn fallback_refresh_url(&mut self, reason: &str) {
        if self.auto_login.mint_id.is_none() && self.auto_login.mint_started.is_none() {
            return;
        }
        self.clear_refresh_mint();
        if !(self.auto_login.refreshing && self.sso.pending) {
            return;
        }
        self.log.push(format!(
            "Auto refresh: {reason}; loading the NPGo page instead"
        ));
        self.open_refresh_webview(apprewrite_core::PRODUCTION_BASE);
    }

    /// Handle the refresh's minted entry URL. `id` is the refresh generation:
    /// anything else is a late reply from a cancelled or superseded refresh.
    fn apply_login_url(&mut self, id: u64, result: Result<ReplyPayload, LiveError>) {
        if self.auto_login.mint_id != Some(id) {
            return;
        }
        let url = match result {
            Ok(ReplyPayload::Typed(value)) => match *value {
                TypedValue::LoginUrl(url) if !url.trim().is_empty() => Some(url),
                _ => None,
            },
            Ok(_) => None,
            Err(err) => {
                self.log.push(format!(
                    "← {LOGIN_URL_LABEL} ERROR [{}] {}",
                    err.kind.label(),
                    err.message
                ));
                None
            }
        };
        match url {
            Some(url) => {
                self.clear_refresh_mint();
                if self.auto_login.refreshing && self.sso.pending {
                    // Values are never logged: the query carries an encrypted
                    // return target.
                    self.log
                        .push("Auto refresh: loading the minted SAML entry URL".to_owned());
                    self.open_refresh_webview(&url);
                }
            }
            None => self.fallback_refresh_url("the SAML entry URL was unavailable"),
        }
    }

    /// Hand `url` to the existing headless WebView. A failure ends the refresh
    /// with the same actionable message as any other inconclusive attempt.
    fn open_refresh_webview(&mut self, url: &str) {
        self.auto_login.refresh_url = Some(url.to_owned());
        if let Err(err) = apprewrite_platform::open_sso_auto(
            url,
            true,
            self.settings.webview_rendering.as_extra(),
        ) {
            self.log.push(format!(
                "Auto refresh: could not open silent WebView ({err})"
            ));
            self.cancel_sso();
            self.refresh_inconclusive(Instant::now());
            self.status = SESSION_EXPIRED_ACTION.to_owned();
            self.login.message = SESSION_EXPIRED_ACTION.to_owned();
            self.notice_session_expired();
        }
    }

    /// True while the headless session refresh is running.
    pub fn background_refresh_running(&self) -> bool {
        self.auto_login.refreshing
    }

    /// Elapsed time of the running refresh; `None` when no refresh is running.
    pub fn background_refresh_elapsed(&self) -> Option<Duration> {
        if !self.auto_login.refreshing {
            return None;
        }
        self.auto_login
            .refresh_started
            .map(|started| started.elapsed())
    }

    /// Outcome and end-to-end duration of the last completed refresh.
    pub fn last_background_refresh(&self) -> Option<RefreshTiming> {
        self.auto_login.last_refresh
    }

    /// Entry point handed to the WebView for the current or last refresh, for
    /// the Diagnostics card. The URL itself is never displayed: its query is an
    /// encrypted return target.
    pub fn last_refresh_source(&self) -> Option<&'static str> {
        self.auto_login.refresh_url.as_deref().map(|url| {
            if url == apprewrite_core::PRODUCTION_BASE {
                "NPGo page"
            } else {
                "SAML entry URL (experimental)"
            }
        })
    }

    /// Diagnostics: run the real automatic refresh now instead of waiting for
    /// the session to expire. It uses the same cookie preparation and headless
    /// WebView hand-off as an expiry-triggered refresh.
    pub fn simulate_background_refresh(&mut self) -> bool {
        if !self.session.live_enabled {
            self.view
                .notice("Live network is unavailable in this build.");
            return false;
        }
        if !apprewrite_platform::SUPPORTS_BACKGROUND_REFRESH {
            self.view
                .notice("Background refresh is only available on mobile.");
            return false;
        }
        if self.auto_login.refreshing || self.sso.pending {
            self.view.notice("A sign-in or refresh is already running.");
            return false;
        }
        self.auto_login.last_refresh = None;
        self.log
            .push("→ Background refresh: started from Diagnostics".to_owned());
        self.start_auto_refresh();
        if self.auto_login.refreshing {
            self.status = "Simulated refresh: restoring session…".to_owned();
            self.login.message = "Simulated refresh: restoring session…".to_owned();
        }
        self.auto_login.refreshing
    }

    /// Per-frame: pick up an authenticated web session from the platform.
    /// Idempotent — at most one `AdoptWebSession` per web-login round-trip.
    pub fn poll_web_session(&mut self) {
        self.poll_linked();
        if self.linked.owns_webview() {
            // The WebView hand-off belongs to another flow.
            return;
        }
        if !self.sso.pending || self.sso.web_session_dispatched {
            return;
        }
        if let Some(session) = apprewrite_platform::take_web_session() {
            self.adopt_web_session(&session.cookies, session.name.as_deref());
        }
    }

    /// Adopt the WebView's exact cookie header as the native session. No
    /// authorization code is involved; core adopts the header directly. The
    /// optional display name was read from the authenticated dashboard by the
    /// WebView; when absent, use a clean fallback instead of a placeholder.
    pub fn adopt_web_session(&mut self, cookies: &str, name: Option<&str>) -> bool {
        if !self.guard_live() {
            return false;
        }
        if !self.sso.pending {
            self.view
                .notice("No sign-in is in progress. Start it first.");
            return false;
        }
        if self.sso.web_session_dispatched {
            return false;
        }
        if cookies.trim().is_empty() {
            self.reject_web_session(
                "The WebView sent no cookies. Complete “Login with email” first.",
            );
            return false;
        }
        let name = name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(WEB_SESSION_NAME_FALLBACK)
            .to_owned();
        self.sso.web_session_dispatched = true;
        self.sso.cookie_names = apprewrite_platform::cookie_names(cookies);
        self.session_cookies = cookies.trim().to_owned();
        self.log.push("→ Adopt web session [user_info]".to_owned());
        let id = self.worker.sso(
            SsoOp::AdoptWebSession {
                cookies: cookies.to_owned(),
                name,
            },
            ADOPT_WEB_SESSION_LABEL,
        );
        self.track_call(id, ADOPT_WEB_SESSION_LABEL);
        if self.auto_login.restoring {
            self.login.message = "Restoring session…".to_owned();
            self.status = "Restoring session…".to_owned();
        } else {
            self.login.message = "Completing web sign-in…".to_owned();
            self.status = "Adopting signed-in web session…".to_owned();
        }
        true
    }

    fn reject_web_session(&mut self, message: &str) {
        self.view.notice(message);
        self.login.message = message.to_owned();
        self.log.push(format!("✗ Web session rejected: {message}"));
    }

    /// Accept a full SSO URI or a bare query from manual paste. Core extracts
    /// the raw query; the app never parses OAuth tokens or invents fields.
    pub fn submit_sso_callback(&mut self, input: &str) -> bool {
        self.dispatch_sso_callback(input, "", false)
    }

    /// Called every frame: hand a deep link or WebView callback from the
    /// platform layer to core. The WebView may deliver cookies instead of a
    /// query; those cookies are forwarded to the same core client.
    pub fn poll_sso_callback(&mut self) {
        self.poll_sso_callback_at(Instant::now());
    }

    fn poll_sso_callback_at(&mut self, now: Instant) {
        // The experimental refresh mint is only worth waiting for briefly; this
        // runs before the pending-gate so the fallback always releases it.
        self.poll_refresh_mint(now);
        let refresh_stalled = self.auto_login.refreshing
            && self.sso.pending
            && !self.sso.web_session_dispatched
            && self.auto_login.refresh_started.is_some_and(|started| {
                now.saturating_duration_since(started) >= AUTO_REFRESH_WATCHDOG
            });
        if refresh_stalled {
            self.log
                .push("Auto refresh: no result from the sign-in WebView; giving up".to_owned());
        }
        // A cancel queued alongside an already-adopted session is stale.
        let cancelled = !self.linked.owns_webview()
            && apprewrite_platform::take_sso_cancelled()
            && !(self.sso.pending && self.sso.web_session_dispatched);
        if cancelled || refresh_stalled {
            // Any close path must release the pending guard, even if a prior
            // frame already cleared it while a late cancellation was queued.
            let was_pending = self.sso.pending;
            let was_refreshing = self.auto_login.refreshing;
            self.cancel_sso();
            self.auto_login.restoring = false;
            if was_refreshing {
                self.refresh_inconclusive(now);
            }
            if was_pending {
                self.status = if was_refreshing {
                    SESSION_EXPIRED_ACTION.to_owned()
                } else {
                    "Sign-in was closed. Use “Login with email” to continue.".to_owned()
                };
                self.login.message = self.status.clone();
                if was_refreshing {
                    self.notice_session_expired();
                }
            }
        }
        if !self.sso.pending || self.sso.finish_dispatched {
            return;
        }
        if let Some(callback) = apprewrite_platform::take_sso_callback() {
            self.dispatch_sso_callback(&callback.uri, &callback.cookies, true);
        }
    }

    fn dispatch_sso_callback(&mut self, input: &str, cookies: &str, from_webview: bool) -> bool {
        if !self.guard_live() {
            return false;
        }
        if !self.sso.pending {
            self.view
                .notice("No Microsoft sign-in is in progress. Start it first.");
            return false;
        }
        if self.sso.finish_dispatched {
            // Deep links can be redelivered; finish exactly once.
            return false;
        }
        let extracted = if from_webview {
            apprewrite_core::sso_callback_query_or_empty(input)
        } else {
            apprewrite_core::sso_callback_query(input)
        };
        let query = match extracted {
            Ok(query) => query,
            Err(err) => {
                self.reject_sso_callback(&err, input);
                return false;
            }
        };
        if from_webview && query.is_empty() && cookies.trim().is_empty() {
            self.reject_sso_callback(
                &apprewrite_core::Error::Other(
                    "callback has no query string and no WebView cookie header".into(),
                ),
                input,
            );
            return false;
        }
        self.abort_linked_refresh();
        self.sso.finish_dispatched = true;
        self.sso.cookie_names = apprewrite_platform::cookie_names(cookies);
        self.log
            .push("→ Finish Microsoft SSO [raw callback query]".to_owned());
        let id = self.worker.sso(
            SsoOp::FinishSso {
                query,
                cookies: cookies.to_owned(),
            },
            SSO_FINISH_LABEL,
        );
        self.track_call(id, SSO_FINISH_LABEL);
        self.login.message = "Waiting for Microsoft sign-in…".to_owned();
        self.status = "Completing Microsoft sign-in…".to_owned();
        true
    }

    /// Visible notice plus a redacted, specific error line on Diagnostics.
    /// This Diagnostics entry includes the scheme, host and query key names,
    /// but not callback values.
    fn reject_sso_callback(&mut self, err: &apprewrite_core::Error, input: &str) {
        self.view.notice(format!("Malformed SSO callback: {err}"));
        self.login.message = "Malformed callback URL; no session was created.".to_owned();
        self.log.push(format!(
            "✗ Malformed SSO callback [{err}] {} (values redacted)",
            apprewrite_core::sso_callback_shape(input)
        ));
    }

    pub fn cancel_sso(&mut self) {
        // Every active sign-in path starts here; the WebView is theirs now.
        self.abort_linked_refresh();
        // A pending mint belongs to the flow being cancelled; its late reply
        // must never open a WebView.
        self.clear_refresh_mint();
        if self.sso.pending {
            self.worker.cancel_sso();
            apprewrite_platform::cancel_background_refresh();
        }
        self.sso = SsoState::default();
        apprewrite_platform::clear_sso_callback();
    }

    fn apply_sso(&mut self, reply: SsoReply) {
        match reply {
            SsoReply::SsoStarted(flow) => {
                if !self.sso.pending {
                    return;
                }
                self.log
                    .push(format!("SSO callback URL: {}", flow.callback_url));
                match apprewrite_platform::open_sso(
                    &flow.authorize_url,
                    self.settings.webview_rendering.as_extra(),
                ) {
                    Ok(()) => {
                        self.login.message = "Waiting for Microsoft sign-in… Complete sign-in in \
                            the in-app window, or paste the callback URL below."
                            .to_owned();
                        self.status = "Waiting for Microsoft sign-in…".to_owned();
                    }
                    Err(err) => {
                        self.view
                            .notice(format!("Could not open the sign-in window: {err}"));
                        self.last_error = Some(LiveError {
                            kind: crate::live::LiveErrorKind::Network,
                            message: err,
                        });
                        self.cancel_sso();
                    }
                }
            }
            SsoReply::SsoFinished(info) => {
                let was_refreshing = self.auto_login.refreshing;
                self.sso = SsoState::default();
                // A code exchange leaves no capturable cookie header to save.
                self.session_cookies.clear();
                self.enter_live(&info.user_name);
                if !was_refreshing {
                    self.login.message =
                        "Microsoft sign-in complete. Live mode is active.".to_owned();
                    self.status = "Microsoft sign-in complete. Loading Home data…".to_owned();
                }
                // Same captured Home refresh as a successful manual session import.
                self.home_auto_loaded = true;
                self.typed_request(TypedOp::HomeRefresh, HOME_REFRESH_LABEL);
            }
            SsoReply::WebSessionAdopted(info) => {
                let was_refreshing = self.auto_login.refreshing;
                self.sso = SsoState::default();
                self.enter_live(&info.user_name);
                if !was_refreshing {
                    self.login.message = "Web sign-in complete. Live mode is active.".to_owned();
                    self.status = "Web sign-in complete. Loading Home data…".to_owned();
                }
                // Same captured Home refresh as any other successful live login.
                // These commands belong to the Rust worker, not the WebView
                // activity, so auto-close cannot cancel them.
                self.home_auto_loaded = true;
                self.typed_request(TypedOp::HomeRefresh, HOME_REFRESH_LABEL);
            }
        }
    }

    /// A new live session starts with an empty view; only core DTOs populate
    /// it. A silent token refresh instead keeps the current view and route.
    pub fn enter_live(&mut self, user_name: &str) {
        FIRST_ENTER_LIVE.call_once(|| apprewrite_platform::startup::mark("first enter_live"));
        // A refreshed cookie header is not proof that the server accepts the
        // session. Keep the attempt consumed until a healthy roles reply (an
        // expiry before that proof ends the refresh as inconclusive);
        // ordinary/manual session entry starts a fresh expiry budget.
        let was_refreshing = self.auto_login.refreshing;
        self.session_explicit =
            !was_refreshing && !self.auto_login.restoring && self.switching_to.is_none();
        if was_refreshing {
            if let Some(started) = self.auto_login.refresh_started {
                let took = started.elapsed();
                self.auto_login.last_refresh = Some(RefreshTiming {
                    succeeded: true,
                    took,
                });
                self.log.push(format!(
                    "Auto refresh: session adopted in {:.1} s",
                    took.as_secs_f32()
                ));
            }
        }
        if !was_refreshing {
            self.auto_login.refresh_attempted = false;
            self.auto_login.refresh_failures = 0;
        }
        self.auto_login.refresh_unconfirmed = was_refreshing;
        self.auto_login.refresh_retry_after = None;
        self.auto_login.refresh_started = None;
        // First successful sign-in makes auto-login the default on next launch.
        self.auto_login.enabled = true;
        self.auto_login.attempted = true;
        self.auto_login.restoring = false;
        self.auto_login.refreshing = false;
        self.auto_login.reset_warmup();
        storage::write_auto_login(self.data_dir.as_deref(), true);
        // A new live session may belong to a different student. Drop any
        // pending IPL alarms before the new schedule arrives; the schedule
        // reply installs the new plan.
        if let Err(err) = crate::notifications::clear_session_reminders() {
            self.log.push(format!("IPL reminders: {err}"));
        }
        self.session.logged_in = true;
        self.session.user_name = user_name.to_owned();
        self.session.role = "Student".to_owned();
        if was_refreshing {
            // A silent token refresh must not move the user or blank the page.
            // Keep the visible route, history, loaded rows, open timetable
            // panels and the Attendance scan result. The adoption path asks for
            // fresh Home data after this returns.
            self.view.source = DataView::Live;
            // Let the fresh card reply re-prove the cached barcode for the new
            // session without hiding the rest of the screen.
            self.card_auto_loaded = false;
        } else {
            self.view = ViewData::live();
            self.mc = McState::default();
            self.live_data.clear();
            self.poll_details.clear();
            self.module_attendance_loaded = None;
            self.home_auto_loaded = false;
            self.timetable_auto_loaded = false;
            self.exams_auto_loaded = false;
            self.balance_auto_loaded = false;
            self.modules_auto_loaded = false;
            self.notifications_auto_loaded = false;
            self.card_auto_loaded = false;
            self.attendance.reset_scan();
            self.class_details.clear();
            self.reset_timetable_tests();
            self.reset_oal_classes();
            self.notifications = NotificationState {
                page_size: 2,
                ..Default::default()
            };
            self.screen = Screen::Home;
            self.history.clear();
        }
        // The cached image and its files survive for same-student reuse, but
        // nothing may show it until a card reply for this session proves the
        // owner. This also covers an empty new identity, which would otherwise
        // match the old owner.
        self.barcode_proven = false;
        // Nothing from this session may be written to an account's profile
        // until its own card reply names the student.
        self.session_bound_key = None;
        self.linked.active_schedule = None;
        // A fresh live session starts a new refresh cycle; an adopted refresh
        // is already answered by the Home request the adoption path sends.
        self.resume_refresh_pending = false;
        self.last_data_refresh = None;
        self.session_health.reset(Instant::now());
        if was_refreshing {
            // Confirm the refreshed session promptly; a healthy reply re-arms
            // the refresh budget for the next expiry.
            self.session_health
                .due_within(Instant::now(), AUTO_REFRESH_CONFIRM);
        }
        self.login.message = "Live session active.".to_owned();
        self.status = if was_refreshing {
            "Session refreshed.".to_owned()
        } else {
            "Live session active; no data loaded yet.".to_owned()
        };
    }

    fn apply_home_refresh(&mut self, refresh: apprewrite_core::api::HomeRefresh) {
        apprewrite_api::view::map_schedule(&refresh.schedule, &mut self.view);
        self.remember_active_schedule(&refresh.schedule);
        self.log.extend(crate::notifications::synchronize_schedule(
            &refresh.schedule,
            chrono::Utc::now().timestamp_millis(),
        ));
        apprewrite_api::view::map_reminder(&refresh.reminder, &mut self.view);
        if refresh.card.student.name.is_empty() {
            // Keep any earlier card; HomeRefresh may omit the card block.
        } else {
            apprewrite_api::view::map_card(&refresh.card, &mut self.view);
            if !self.bind_account(&refresh.card.student) {
                return;
            }
            self.apply_card_barcode(&refresh.card.student);
        }
        self.status = format!("Home refresh: {} class(es) loaded", refresh.schedule.len());
        if refresh.schedule.is_empty() {
            // Diagnostics keep the facts; a global notice would repeat on every
            // screen and is not actionable on its own.
            self.log
                .push("Home schedule: the server returned 0 classes (empty list).".to_owned());
            self.refresh_if_degraded("Home refresh returned no classes and no identity");
        }
    }

    /// A live session with no student identity is degraded even when the roles
    /// ping still reports healthy. Empty identity-bearing replies (CardInfo,
    /// schedule) therefore ask for an automatic transparent refresh. The
    /// `may_refresh` gate permits one attempt until health is proven, so later
    /// degraded replies cannot create a refresh loop.
    fn refresh_if_degraded(&mut self, source: &str) {
        if self.session.logged_in
            && self.is_live()
            && self.view.student.name.trim().is_empty()
            && self.auto_login.may_refresh()
        {
            self.on_session_expired(source);
        }
    }

    /// Adopt the barcode from a mapped card. A different student's cached card
    /// is removed first, including the app-private file and owner metadata, so
    /// it can never be shown as the new student's. A fresh barcode delivered
    /// by this reply always counts as proof for the current session. When the
    /// reply omits the barcode, the cache is reused only if the reply names the
    /// same student, so an empty new identity can never match the old owner.
    /// Values are never logged.
    fn apply_card_barcode(&mut self, student: &apprewrite_core::model::StudentInfo) {
        let identity = barcode_owner_for(student);
        let owner = self
            .barcode
            .as_ref()
            .and_then(|barcode| barcode.owner.as_deref());
        if !barcode_owner_matches(owner, identity.as_deref()) {
            self.clear_barcode();
        }
        let Some(png) = apprewrite_api::view::barcode_png(student.student_barcode.as_ref()) else {
            // The same student may omit the barcode from a later reply; keep
            // the cache that already belongs to them. A reply naming the same
            // owner proves it; one naming nobody neither proves nor disproves
            // an existing proof, so an empty identity never matches the old
            // owner after a new session started.
            if let Some(identity) = identity.as_deref() {
                let cached_owner = self
                    .barcode
                    .as_ref()
                    .and_then(|barcode| barcode.owner.as_deref());
                self.barcode_proven =
                    self.barcode.is_some() && barcode_owner_matches(cached_owner, Some(identity));
            }
            return;
        };
        let unchanged = self
            .barcode
            .as_ref()
            .is_some_and(|barcode| barcode.png == png);
        let owner_changed = self
            .barcode
            .as_ref()
            .and_then(|barcode| barcode.owner.as_deref())
            != identity.as_deref();
        if !unchanged {
            self.barcode = Some(apprewrite_api::Barcode {
                png: png.clone(),
                owner: identity.clone(),
            });
        } else if owner_changed {
            if let Some(barcode) = self.barcode.as_mut() {
                barcode.owner = identity.clone();
            }
        }
        // This card reply carried the image itself, so it belongs to the
        // session even when the payload omitted a comparable identity.
        self.barcode_proven = true;
        if owner_changed {
            match identity.as_deref() {
                Some(owner) => crate::storage::write_barcode_owner(&self.profile_dir, owner),
                None => crate::storage::remove_barcode_owner(&self.profile_dir),
            }
        }
        if !unchanged {
            crate::storage::write_barcode(&self.profile_dir, &png);
        }
    }

    /// Drop the in-memory barcode and both app-private cache files. The proof
    /// belongs to the dropped image, so it is cleared as well.
    fn clear_barcode(&mut self) {
        self.barcode = None;
        self.barcode_proven = false;
        storage::remove_barcode(&self.profile_dir);
    }

    pub(crate) fn apply_typed(&mut self, label: &str, value: TypedValue) {
        if label == "Validate session" {
            match value {
                TypedValue::HomeRefresh(refresh) => {
                    // Roles + Home schedule already succeeded in core. Enter
                    // live with those rows; no second Home refresh is needed.
                    self.enter_live(WEB_SESSION_NAME_FALLBACK);
                    self.apply_home_refresh(refresh);
                    self.home_auto_loaded = true;
                    // A degraded import has already asked for the transparent
                    // refresh; keep that truthful status instead of claiming
                    // the data loaded.
                    if !self.auto_login.refreshing {
                        self.status = "Session imported. Live data loaded.".to_owned();
                    }
                }
                _ => {
                    self.view
                        .notice("Unexpected validation payload. Live mode was not enabled.");
                }
            }
            return;
        }
        if self.view.source != DataView::Live {
            return;
        }
        match value {
            TypedValue::UserSchedule(rows) => {
                // An empty successful read is not the same as a failed one:
                // record the count so Diagnostics can tell them apart.
                self.log.push(format!(
                    "Home schedule: server returned {} class(es)",
                    rows.len()
                ));
                if rows.is_empty() {
                    self.view
                        .notice("Home schedule: the server returned 0 classes (no error).");
                }
                apprewrite_api::view::map_schedule(&rows, &mut self.view);
                self.remember_active_schedule(&rows);
                // Schedule the IPL reminders from the raw live rows: the board
                // also carries OAL rows and custom classes live elsewhere, and
                // neither may produce a notification.
                self.log.extend(crate::notifications::synchronize_schedule(
                    &rows,
                    chrono::Utc::now().timestamp_millis(),
                ));
                // A late schedule reply must not leave a second copy of the
                // same class inside the open CT & Exam panel.
                self.remove_panel_board_duplicates();
                if rows.is_empty() {
                    self.refresh_if_degraded("User schedule returned no classes and no identity");
                }
            }
            TypedValue::ModuleList(rows) => {
                apprewrite_api::view::map_modules(&rows, &mut self.view)
            }
            TypedValue::TermPeriod(term) => {
                apprewrite_api::view::map_term_period(&term, &mut self.view)
            }
            TypedValue::ModuleAttendance(module_id, attendance) => {
                apprewrite_api::view::map_module_attendance(
                    &module_id,
                    &attendance,
                    &mut self.view,
                );
                let rows = std::mem::take(&mut self.view.attendance_classes);
                self.note_module_view(&module_id, &rows);
                self.view.attendance_classes = rows;
                self.module_attendance_loaded = Some(module_id);
            }
            TypedValue::HomeModuleStatus(module_id, attendance) => {
                self.apply_home_module_status(&module_id, &attendance);
            }
            TypedValue::CardInfo(card) => {
                apprewrite_api::view::map_card(&card, &mut self.view);
                if !card.student.name.is_empty() {
                    if !self.bind_account(&card.student) {
                        return;
                    }
                    self.apply_card_barcode(&card.student);
                }
                // An adopted session can still pass the roles ping while its
                // identity calls return nothing. That is a degraded session,
                // not a legitimate profile-less student.
                if self.view.student.name.trim().is_empty() {
                    self.refresh_if_degraded("Card info returned no identity");
                }
            }
            TypedValue::Notifications(rows) => {
                apprewrite_api::view::map_notifications(&rows, &mut self.view)
            }
            TypedValue::NotificationBlock(blocked) => {
                self.view.notifications_blocked = blocked;
            }
            TypedValue::NotificationDetail(id, detail) => {
                self.poll_details.insert(id, detail.quick_poll.clone());
                apprewrite_api::view::map_notification_detail(&detail, &mut self.view);
            }
            TypedValue::ExamResults(results) => {
                apprewrite_api::view::map_exam(&results, &mut self.view)
            }
            TypedValue::Balance(balance) => {
                apprewrite_api::view::map_balance(&balance, &mut self.view)
            }
            TypedValue::Mc(_) => {} // Routed by request ID before shared diagnostics.
            TypedValue::HomeReminder(reminder) => {
                apprewrite_api::view::map_reminder(&reminder, &mut self.view)
            }
            TypedValue::HomeRefresh(refresh) => self.apply_home_refresh(refresh),
            TypedValue::AttendanceInfo(info) => self.apply_attendance_info(info),
            TypedValue::AttendanceSummary {
                class_key,
                details,
                attendance,
            } => self.apply_attendance_summary(class_key, details, attendance),
            TypedValue::AttendanceRemarkSaved { id, remarks } => {
                self.apply_attendance_remark_saved(id, remarks);
            }
            TypedValue::ClassDetails { key, details } => {
                let teachers = apprewrite_api::view::class_teachers(&details);
                self.class_details.finish(&key, teachers);
                // The same reply carries the student's own attendance status,
                // so Home keeps a green/red row even for check-ins made
                // outside this app.
                self.note_class_status(&key, &details);
            }
            TypedValue::TimetableTests(tests) => {
                self.timetable_tests_loading = false;
                self.timetable_tests_error = None;
                let board_keys = self.visible_board_slots();
                self.timetable_tests = Some(apprewrite_api::view::map_timetable_tests(
                    &tests,
                    &board_keys,
                ));
            }
            TypedValue::OalClasses(rows) => {
                self.oal_loading = false;
                apprewrite_api::view::map_oal_classes(&rows, &mut self.view);
                // The panel may already hold the same CT/exam key, though the
                // board now owns it.
                self.remove_panel_board_duplicates();
            }
            TypedValue::ActionDone => {
                self.status = format!("{label}: done");
            }
            TypedValue::UserInfo(_) => {}
            // Handled in `drain_replies`; it never reaches the typed-apply path.
            TypedValue::LoginUrl(_) => {}
            TypedValue::SessionRoles(roles) => {
                // A roles reply completed the health request, even when its
                // payload proves expiry. Transport failures alone use the
                // shorter retry schedule in `handle_error`.
                self.session_health.finished(Instant::now(), true);
                if roles.is_expired() {
                    self.on_session_expired(label);
                } else {
                    // Only a non-expired roles reply proves that a refreshed
                    // session is usable and earns another expiry refresh.
                    self.auto_login.refresh_succeeded();
                }
            }
        }
    }

    /// Request the per-module attendance list once per module. The captured
    /// screen sends `PercentValue: 0` on initial load; the server returns the
    /// authoritative module percentage alongside the rows.
    pub fn load_module_attendance(&mut self, module_id: &str) -> bool {
        if !self.session.logged_in {
            return false;
        }
        if self.module_attendance_loaded.as_deref() == Some(module_id) {
            return false;
        }
        self.module_attendance_loaded = Some(module_id.to_owned());
        // Captured initial loads send PercentValue 0; the server response
        // carries the real Percentage, so do not pre-compute it here.
        self.typed_request(
            TypedOp::ModuleAttendance {
                module_id: module_id.to_owned(),
                percent_value: 0,
            },
            format!("{MODULE_ATTENDANCE_LABEL_PREFIX}{module_id}"),
        )
    }

    /// Build one core `QuickPollResponse` per question from typed detail +
    /// the UI's per-question selection, then submit the full list.
    pub fn submit_live_poll(&mut self, id: i64) -> bool {
        let Some(details) = self.poll_details.get(&id).cloned() else {
            self.status = "Open the notification to load quick-poll details first.".to_owned();
            return false;
        };
        let mut responses = Vec::new();
        let mut missing = 0;
        for group in &details {
            for question in &group.questions {
                let index = self
                    .notifications
                    .poll_choice
                    .get(&(id, question.id))
                    .copied()
                    .unwrap_or(0);
                let options: Vec<_> = group
                    .answer_option_list
                    .iter()
                    .filter(|option| option.question_id == question.id)
                    .collect();
                let options = if options.is_empty() {
                    group.answer_option_list.iter().collect::<Vec<_>>()
                } else {
                    options
                };
                let Some(option) = options.get(index) else {
                    missing += 1;
                    continue;
                };
                responses.push(QuickPollResponse {
                    notification_id: id,
                    question_id: question.id,
                    answer_list: vec![QuickPollAnswer {
                        answer_id: option.id,
                        value: option.value.clone(),
                        is_selected: true,
                    }],
                    has_error: false,
                });
            }
        }
        if missing > 0 {
            self.view.notice(format!(
                "Live quick poll: {missing} question(s) had no answer options."
            ));
        }
        if responses.is_empty() {
            self.status = "No answer options were available in the live quick poll.".to_owned();
            return false;
        }
        self.typed_request(
            TypedOp::SubmitQuickPoll { id, responses },
            "Quick poll answer",
        )
    }

    pub fn logout(&mut self) {
        self.cancel_sso();
        // A different student may sign in next. Never let the previous
        // student's IPL reminders reach them.
        if let Err(err) = crate::notifications::clear_session_reminders() {
            self.log.push(format!("IPL reminders: {err}"));
        }
        // An explicit sign-out suppresses launch-style restoration; re-enabling
        // live here must not silently re-adopt the WebView jar.
        self.auto_login.attempted = true;
        self.auto_login.restoring = false;
        self.auto_login.refreshing = false;
        self.auto_login.reset_warmup();
        // Signing out is final until the next explicit sign-in: no launch
        // restore or background refresh may sign the user back in silently.
        self.auto_login.enabled = false;
        self.auto_login.refresh_unconfirmed = false;
        self.auto_login.refresh_failures = 0;
        self.auto_login.refresh_retry_after = None;
        storage::write_auto_login(self.data_dir.as_deref(), false);
        if let Err(err) = apprewrite_platform::clear_apprewrite_auth_cookies() {
            self.log
                .push(format!("Sign out: WebView session not cleared ({err})"));
        }
        // Replies still in flight belong to the session being ended: a late
        // adoption must never sign the user back in.
        self.invalidate_pending();
        // Best effort: ask the worker to revoke the live server session and
        // drop its client before the local state is cleared. Local sign-out
        // never waits here.
        if self.session.logged_in {
            let id = self.worker.logout();
            self.track_call(id, SIGN_OUT_LABEL);
        }
        // The revoked session can no longer be restored by an account switch.
        // The record and its profile stay so the student can sign in again.
        if let Some(key) = self.accounts.active.clone() {
            self.forget_account_session(&key);
        }
        self.session_cookies.clear();
        self.switching_to = None;
        self.reset_live_session();
        // Check-in marks are session data too: an explicit sign-out must not
        // leave them for the next student who uses this profile.
        storage::remove_attendance_marks(&self.profile_dir);
        // The barcode identifies one student. Drop the decoded copy, the PNG,
        // the owner metadata and the cached files so the next student can never
        // see it. The cache survives ordinary app restarts only while the same
        // session exists.
        self.clear_barcode();
        self.last_error = None;
        self.status = "Signed out.".to_owned();
    }

    /// Drop every piece of live-session state and return to the Login screen.
    /// Profile files (timetable, barcode) and the server session are left to
    /// the caller.
    fn reset_live_session(&mut self) {
        self.mc = McState::default();
        self.session = Session::default();
        self.session_bound_key = None;
        self.login = LoginState::default();
        self.view.clear();
        self.live_data.clear();
        self.poll_details.clear();
        self.module_attendance_loaded = None;
        self.home_auto_loaded = false;
        self.timetable_auto_loaded = false;
        self.exams_auto_loaded = false;
        self.balance_auto_loaded = false;
        self.modules_auto_loaded = false;
        self.notifications_auto_loaded = false;
        self.card_auto_loaded = false;
        self.session_health = SessionHealth::default();
        self.last_data_refresh = None;
        self.resume_refresh_pending = false;
        self.attendance = AttendanceState::default();
        self.home_status = StatusBoard::default();
        self.pending_scan = None;
        self.linked.reset_view();
        self.class_details.clear();
        self.reset_timetable_tests();
        self.reset_oal_classes();
        self.timetable_selected = None;
        self.saved_list_open = false;
        self.saved_view = None;
        self.add_open = false;
        self.add_form = AddClassForm::default();
        self.add_error.clear();
        self.export_open = false;
        self.import_open = false;
        self.import_text.clear();
        self.import_error.clear();
        self.screen = Screen::Login;
        self.history.clear();
    }

    /// Convenience for internal reply handling: the last successful reply for
    /// a label.
    fn live(&self, label: &str) -> Option<&Value> {
        self.live_data.get(label)
    }

    pub fn is_live(&self) -> bool {
        self.view.source == DataView::Live
    }

    pub fn catalogue_count(&self) -> usize {
        apprewrite_core::catalogue::ACTIONS.len()
    }
}

/// Targeted app-test seeding for state that is intentionally private. These
/// helpers exist only for the `test-helpers` feature so production callers
/// cannot mutate private state directly.
#[cfg(feature = "test-helpers")]
#[doc(hidden)]
impl AppState {
    pub fn seed_notice(&mut self, message: &str) {
        self.view.notice(message);
    }

    pub fn seed_notifications(
        &mut self,
        notifications: Vec<apprewrite_api::model::UiNotification>,
    ) {
        self.view.notifications = notifications;
    }

    /// Place the app on a route without exercising `navigate`, so history
    /// expectations in dispatch tests stay exactly as they were.
    pub fn set_screen_fixture(&mut self, screen: Screen) {
        self.screen = screen;
    }

    /// Mark the timetable autoload guard as already consumed for a render-only
    /// layout test without dispatching a live request.
    pub fn set_timetable_auto_loaded_fixture(&mut self, loaded: bool) {
        self.timetable_auto_loaded = loaded;
    }

    /// Seed custom timetable rows for a layout test.
    pub fn seed_custom_classes(&mut self, classes: Vec<UiClass>) {
        self.custom_classes = classes;
    }

    /// Open the CT & Exam panel with canned rows for a layout test.
    pub fn seed_timetable_tests(&mut self, tests: TimetableTests) {
        self.timetable_tests_open = true;
        self.timetable_tests = Some(tests);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{Reply, SessionRoles};

    #[test]
    fn live_network_is_available_without_a_toggle() {
        let state = fresh_state("network-available");
        assert!(state.session.live_enabled);
        assert!(!state.session.logged_in);
        assert_eq!(state.view.source, DataView::Empty);
        assert_eq!(state.screen, Screen::Login);
        assert_eq!(state.status, "No live session active.");
    }

    #[test]
    fn display_name_rejects_the_session_placeholder() {
        let mut state = fresh_state("display-name");
        assert_eq!(state.display_name(), None);
        state.session.user_name = "Signed in".to_owned();
        assert_eq!(state.display_name(), None);
        state.session.user_name = "Live Student".to_owned();
        assert_eq!(state.display_name(), Some("Live Student"));
        state.view.student.name = "Card Student".to_owned();
        assert_eq!(state.display_name(), Some("Card Student"));
    }

    #[test]
    fn role_name_rejects_the_placeholder_and_trims() {
        let mut state = fresh_state("role-name");
        assert_eq!(state.role_name(), None);
        state.session.role = "   ".to_owned();
        assert_eq!(state.role_name(), None);
        state.session.role = "Signed in".to_owned();
        assert_eq!(state.role_name(), None);
        state.session.role = "signed in".to_owned();
        assert_eq!(state.role_name(), None);
        state.session.role = " Kenny Wong ".to_owned();
        assert_eq!(state.role_name(), Some("Kenny Wong"));
        state.session.role = "Student".to_owned();
        assert_eq!(state.role_name(), Some("Student"));
    }

    /// Regression: the demo entry point and its state transition were removed.
    /// From a fresh launch the only reachable views are Empty (signed out) and
    /// Live (after a live sign-in or session import); no sample rows exist.
    #[test]
    fn demo_mode_is_unreachable_from_a_fresh_launch() {
        let mut state = fresh_state("fresh-launch");
        assert_eq!(state.screen, Screen::Login);
        assert_eq!(state.view.source, DataView::Empty);
        assert!(state.view.is_empty());
        assert!(!state.session.logged_in);
        assert!(!state.is_live());

        // Navigating and draining worker replies cannot conjure sample data.
        state.navigate(Screen::Home);
        state.drain_replies();
        assert_eq!(state.view.source, DataView::Empty);
        assert!(state.view.is_empty());
        assert!(state.session.user_name.is_empty());

        // The only view transition is a live session, which starts empty.
        state.enter_live("Live Student");
        assert_eq!(state.view.source, DataView::Live);
        assert!(state.view.is_empty());
        assert!(state.session.logged_in);

        // Signing out returns to the empty view; it never returns to a demo.
        state.logout();
        assert_eq!(state.view.source, DataView::Empty);
        assert!(state.view.is_empty());
        assert_eq!(state.screen, Screen::Login);
    }

    #[test]
    fn request_is_blocked_when_the_internal_network_guard_is_off() {
        let mut state = fresh_state("guard-off");
        state.session.live_enabled = false;
        assert!(!state.raw_request(
            "screenservices/NPGo/ActionDoLogout",
            RawKind::Server,
            "Logout",
            Value::Null,
            Map::new()
        ));
        assert_eq!(
            state.last_error.as_ref().unwrap().kind,
            crate::live::LiveErrorKind::Config
        );
    }

    #[test]
    fn live_session_import_starts_with_an_empty_view() {
        let mut state = fresh_state("session-import");
        assert!(state.view.is_empty());

        // A live session import starts from an empty view, not from sample rows.
        state.enter_live("Live Student");
        assert!(state.is_live());
        assert!(state.view.is_empty());
        assert!(state.view.classes.is_empty());
        assert!(state.view.modules.is_empty());
        assert!(state.view.notifications.is_empty());
        assert!(state.view.student.name.is_empty());
        assert!(state.view.balance_total.is_empty());
        assert!(state.view.exam.modules.is_empty());

        // A typed core DTO populates only the live view.
        let class = apprewrite_core::model::ClassInfo {
            primary_key: "live-1".into(),
            subject: "Live class".into(),
            start_time: "2026-11-24T09:00:00".into(),
            class_type_id: apprewrite_core::model::CLASS_TYPE_IPL,
            ..Default::default()
        };
        state.apply_typed(
            "Home schedule",
            TypedValue::UserSchedule(vec![class.clone()]),
        );
        assert_eq!(state.view.classes.len(), 1);
        assert_eq!(state.view.classes[0].subject, "Live class");

        // Signing out clears everything again.
        state.logout();
        assert!(state.view.is_empty());
        assert_eq!(state.view.source, DataView::Empty);
    }

    #[test]
    fn live_module_and_attendance_dtos_populate_the_view() {
        let mut state = live_state();
        state.enter_live("Live Student");
        let module = apprewrite_core::model::ModuleListEntry {
            module_primary_key: "m1".into(),
            description: "CYBER OPS".into(),
            attendance_rate: 0.9333333333333333,
            ..Default::default()
        };
        state.apply_typed("Module list", TypedValue::ModuleList(vec![module]));
        assert_eq!(state.view.modules[0].name, "CYBER OPS");
        assert!((state.view.modules[0].attendance_rate - 93.33333333333333).abs() < 1e-9);

        state.apply_typed(
            "Term period",
            TypedValue::TermPeriod(apprewrite_core::model::TermPeriodInfo {
                term_begin_date: "2026-10-18T16:00:00Z".into(),
                term_end_date: "2027-03-11T16:00:00Z".into(),
                freeze_date: "2027-01-29".into(),
                grade_cap_date: "2027-02-02".into(),
            }),
        );
        assert!(
            state
                .view
                .term_period
                .as_ref()
                .is_some_and(|term| term.label.contains("Semester"))
        );

        let attendance = apprewrite_core::model::ModuleAttendance {
            list: apprewrite_core::model::ClassAttendanceList {
                list: vec![apprewrite_core::model::ClassAttendance {
                    primary_key: "c1".into(),
                    class_description: "CYBER OPS".into(),
                    start_date_time: "2026-11-13T02:00:00Z".into(),
                    end_date_time: "2026-11-13T04:00:00Z".into(),
                    status_attendance_id: apprewrite_core::model::ATTENDANCE_PRESENT,
                    status_attendance_label: "Present".into(),
                    ..Default::default()
                }],
            },
            percentage: 1.0,
            period: "Semester: 19 Oct 2026 - 12 Mar 2027".into(),
            ..Default::default()
        };
        state.apply_typed(
            "Module attendance m1",
            TypedValue::ModuleAttendance("m1".into(), attendance),
        );
        assert_eq!(state.view.attendance_module, "m1");
        assert_eq!(state.view.attendance_classes.len(), 1);
        assert_eq!(state.view.attendance_classes[0].status, "Present");
        assert_eq!(state.module_attendance_loaded.as_deref(), Some("m1"));
    }

    #[test]
    fn notification_list_entries_and_block_state_are_visible() {
        use apprewrite_core::model::{Notification, NotificationListEntry, NotificationStudent};

        let mut state = live_state();
        state.enter_live("Live Student");
        state.apply_typed(
            "Notification page",
            TypedValue::Notifications(vec![NotificationListEntry {
                notification_student: NotificationStudent {
                    notification_id: 7,
                    notification_is_opened: true,
                    has_acknowlegded_notification: true,
                    ..Default::default()
                },
                notification: Notification {
                    id: 7,
                    title: "Lab poll".into(),
                    body: "Choose a slot".into(),
                    notification_type_id: apprewrite_core::model::NOTIFICATION_TYPE_QUICK_POLL,
                    ..Default::default()
                },
            }]),
        );
        assert_eq!(state.view.notifications.len(), 1);
        assert!(state.view.notifications[0].opened);
        assert!(state.view.notifications[0].acknowledged);

        state.apply_typed(
            "Notification block check",
            TypedValue::NotificationBlock(true),
        );
        assert!(state.view.notifications_blocked);
        state.apply_typed(
            "Notification block check",
            TypedValue::NotificationBlock(false),
        );
        assert!(!state.view.notifications_blocked);
    }

    fn live_state() -> AppState {
        let mut state =
            AppState::new_with_worker(Some(temp_data_dir("live")), Worker::new_recording());
        state.session.live_enabled = true;
        state
    }

    /// The launch probe runs off-thread; the host delivers its result on the
    /// next poll, so one dispatch plus one drain settles a probe.
    fn poll_launch(state: &mut AppState) {
        state.poll_auto_login();
        state.poll_auto_login();
    }

    #[test]
    fn silent_refresh_keeps_the_screen_history_and_scan_result() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.navigate(Screen::Attendance);
        state.view.student.name = "Live Student".to_owned();
        state.attendance.message = "Checked in".to_owned();

        // A token refresh adopts the same session; it must not navigate.
        state.auto_login.refreshing = true;
        state.enter_live("Live Student");

        assert_eq!(state.screen, Screen::Attendance);
        assert_eq!(state.history, vec![Screen::Home]);
        assert_eq!(state.view.student.name, "Live Student");
        assert_eq!(state.attendance.message, "Checked in");
        assert_eq!(state.status, "Session refreshed.");
    }

    #[test]
    fn a_new_live_session_still_opens_home_and_clears_the_scan() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.navigate(Screen::Attendance);
        state.attendance.message = "Checked in".to_owned();

        state.enter_live("Live Student");

        assert_eq!(state.screen, Screen::Home);
        assert!(state.history.is_empty());
        assert!(state.attendance.message.is_empty());
    }

    #[test]
    fn app_resume_refreshes_shared_data_on_any_screen() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.navigate(Screen::Attendance);
        state.home_auto_loaded = true;
        state.last_data_refresh = Some(Instant::now());
        let _ = state.worker.take_typed_labels();

        state.on_app_resume();
        state.poll_app_refresh();

        assert_eq!(
            state.worker.take_typed_labels(),
            vec![HOME_REFRESH_LABEL.to_owned()]
        );
        assert_eq!(
            state.screen,
            Screen::Attendance,
            "the refresh never navigates"
        );
    }

    #[test]
    fn pull_refresh_on_attendance_reloads_the_shared_schedule() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.navigate(Screen::Attendance);
        let _ = state.worker.take_typed_labels();

        state.refresh_current_screen();

        assert_eq!(
            state.worker.take_typed_labels(),
            vec![HOME_REFRESH_LABEL.to_owned()],
            "Attendance has no request of its own; it reuses the schedule"
        );
    }

    #[test]
    fn app_refresh_loads_shared_data_without_visiting_home() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.navigate(Screen::Attendance);
        assert!(!state.home_auto_loaded);
        let _ = state.worker.take_typed_labels();

        state.poll_app_refresh();

        assert_eq!(
            state.worker.take_typed_labels(),
            vec![HOME_REFRESH_LABEL.to_owned()]
        );
        assert!(state.home_auto_loaded);
    }

    #[test]
    fn app_refresh_timer_fires_off_home() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.navigate(Screen::Attendance);
        state.home_auto_loaded = true;
        state.last_data_refresh = Some(Instant::now() - DATA_REFRESH_INTERVAL);
        let _ = state.worker.take_typed_labels();

        state.poll_app_refresh();

        assert_eq!(
            state.worker.take_typed_labels(),
            vec![HOME_REFRESH_LABEL.to_owned()]
        );
    }

    #[test]
    fn app_refresh_does_not_duplicate_the_adoption_home_refresh() {
        let mut state = live_state();
        state.enter_live("Live Student");
        // The sign-in/adoption path already dispatched its Home refresh.
        state.home_auto_loaded = true;
        let _ = state.worker.take_typed_labels();

        state.poll_app_refresh();

        assert!(
            state.worker.take_typed_labels().is_empty(),
            "the timer starts from the adoption request instead of repeating it"
        );
        assert!(state.last_data_refresh.is_some());
    }

    #[test]
    fn logout_revokes_live_session_once_and_clears_local_state() {
        let mut state = live_state();
        state.enter_live("Live Student");
        assert!(state.is_live());

        state.logout();
        assert_eq!(
            state.worker.take_logout_ops(),
            vec![SIGN_OUT_LABEL.to_owned()]
        );
        assert!(!state.session.logged_in);
        assert!(!state.is_live());
        assert_eq!(state.screen, Screen::Login);
        assert!(state.view.is_empty());
        assert!(state.live_data.is_empty());
        assert!(state.last_error.is_none());

        // The worker dropped its client: a repeated local sign-out sends
        // nothing more, but still leaves the login screen in place.
        state.logout();
        assert!(state.worker.take_logout_ops().is_empty());
        assert_eq!(state.screen, Screen::Login);
    }

    #[test]
    fn logged_out_reply_is_a_log_only_no_op() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.logout();

        state.worker.inject(Reply {
            id: 1,
            label: SIGN_OUT_LABEL.to_owned(),
            result: Ok(ReplyPayload::LoggedOut),
        });
        state.drain_replies();
        assert_eq!(state.screen, Screen::Login);
        assert_eq!(state.status, "Signed out.");
        assert!(state.last_error.is_none());
        assert!(state.view.is_empty());
        assert!(state.live_data.is_empty());
    }

    #[test]
    fn sign_out_error_keeps_login_screen_unblocked() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.logout();

        state.worker.inject(Reply {
            id: 1,
            label: SIGN_OUT_LABEL.to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "offline".to_owned(),
            }),
        });
        state.drain_replies();
        assert!(!state.session.logged_in);
        assert!(!state.is_live());
        assert_eq!(state.screen, Screen::Login);
        assert!(state.view.is_empty());
        assert!(state.last_error.is_none());
        assert_eq!(state.status, "Signed out.");
        assert!(state.log.iter().any(|line| line.contains("offline")));
    }

    #[test]
    fn begin_sso_carries_the_session_base_url() {
        let mut state = live_state();
        state.session.base_url = "https://sso.test/NPGo/".to_owned();
        let expected = state.session.base_url.clone();
        assert!(state.begin_sso());
        assert_eq!(
            state.worker.take_sso_ops(),
            vec![SsoOp::BeginSso { base: expected }]
        );

        // The editable field is trimmed once, at the boundary, as for Configure.
        let mut padded = live_state();
        padded.session.base_url = "  https://sso.test/NPGo/  ".to_owned();
        assert!(padded.begin_sso());
        assert_eq!(
            padded.worker.take_sso_ops(),
            vec![SsoOp::BeginSso {
                base: "https://sso.test/NPGo/".to_owned(),
            }]
        );
    }

    #[test]
    fn sso_callback_accepts_full_uri_and_bare_query() {
        for input in [
            "com.apprewrite.npgo://osapps.np.edu.sg?code=x&state=y",
            "code=x&state=y",
        ] {
            let mut state = live_state();
            assert!(state.begin_sso());
            assert!(state.submit_sso_callback(input));
            assert_eq!(
                state.worker.take_sso_ops(),
                vec![
                    SsoOp::BeginSso {
                        base: apprewrite_core::PRODUCTION_BASE.to_owned(),
                    },
                    SsoOp::FinishSso {
                        query: "code=x&state=y".to_owned(),
                        cookies: String::new(),
                    },
                ]
            );
        }
    }

    #[test]
    fn malformed_sso_callback_notices_without_live_mode() {
        let mut state = live_state();
        assert!(state.begin_sso());
        // Invalid URI with a secret value: the notice and event log must carry
        // the specific error and only the redacted shape (never the value).
        assert!(!state.submit_sso_callback(
            "com.apprewrite.npgo://osapps.np.edu.sg?code=SUPERSECRET with space"
        ));
        assert!(!state.is_live());
        assert!(!state.session.logged_in);
        assert!(
            state
                .view
                .notices
                .iter()
                .any(|notice| notice.contains("Malformed SSO callback"))
        );
        let log = state.log.join("\n");
        assert!(log.contains("Malformed SSO callback"), "{log}");
        assert!(log.contains("whitespace"), "{log}");
        assert!(
            log.contains("com.apprewrite.npgo://osapps.np.edu.sg"),
            "{log}"
        );
        assert!(log.contains("keys=[code]"), "{log}");
        assert!(!log.contains("SUPERSECRET"), "{log}");
        assert_eq!(
            state.worker.take_sso_ops(),
            vec![SsoOp::BeginSso {
                base: apprewrite_core::PRODUCTION_BASE.to_owned(),
            }]
        );
    }

    #[test]
    fn sso_never_starts_when_the_internal_network_guard_is_off() {
        let mut state = fresh_state("sso-guard-off");
        state.session.live_enabled = false;
        assert!(!state.begin_sso());
        assert!(!state.submit_sso_callback("code=x"));
        assert!(state.worker.take_sso_ops().is_empty());
        assert_eq!(
            state.last_error.as_ref().unwrap().kind,
            crate::live::LiveErrorKind::Config
        );
    }

    #[test]
    fn timeout_reply_recovers_the_home_screen() {
        let mut state = live_state();
        state.enter_live("Live Student");
        assert!(state.typed_request(TypedOp::HomeReminder, "Home reminder"));
        assert!(state.has_pending_work());
        assert!(state.status.contains("Requesting Home reminder"));

        state.worker.inject(Reply {
            id: 1,
            label: "Home reminder".to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Timeout,
                message: "request Home reminder timed out after 30000 ms".to_owned(),
            }),
        });
        state.drain_replies();
        assert_eq!(
            state.last_error.as_ref().unwrap().kind,
            crate::live::LiveErrorKind::Timeout
        );
        assert!(state.status.contains("failed"), "{}", state.status);
        assert!(
            state
                .view
                .notices
                .iter()
                .any(|notice| notice.contains("timed out")),
            "a timed-out Home call must be visible, not look like progress"
        );
        assert!(
            state
                .log
                .iter()
                .any(|line| line.contains("Home reminder ERROR [Timed out]"))
        );
        assert!(!state.has_pending_work());
    }

    #[test]
    fn empty_schedule_and_failed_schedule_are_distinguishable() {
        let mut state = live_state();
        state.enter_live("Live Student");
        // A real identity keeps this about empty-vs-failed reads rather than
        // the no-identity degraded-session path.
        state.view.student.name = "Live Student".to_owned();

        state.worker.inject(Reply {
            id: 1,
            label: "Home schedule".to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::UserSchedule(
                vec![],
            )))),
        });
        state.drain_replies();
        assert!(state.view.classes.is_empty());
        assert!(
            state
                .log
                .iter()
                .any(|line| line.contains("Home schedule: server returned 0 class(es)"))
        );
        assert!(
            state
                .view
                .notices
                .iter()
                .any(|notice| notice.contains("0 classes"))
        );
        assert!(state.last_error.is_none());

        state.worker.inject(Reply {
            id: 2,
            label: "Home schedule".to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Unverified,
                message: "missing `List` in server response".to_owned(),
            }),
        });
        state.drain_replies();
        assert!(state.last_error.is_some());
        assert!(
            state
                .log
                .iter()
                .any(|line| line.contains("Home schedule ERROR [Unverified server contract]"))
        );
        assert!(state.view.classes.is_empty());
    }

    #[test]
    fn watchdog_releases_a_request_that_never_replies() {
        let mut state = live_state();
        state.enter_live("Live Student");
        assert!(state.typed_request(TypedOp::HomeReminder, "Home reminder"));
        for call in state.pending.values_mut() {
            call.started = Instant::now() - Duration::from_secs(60);
        }
        state.drain_replies();
        assert!(!state.has_pending_work());
        assert_eq!(
            state.last_error.as_ref().unwrap().kind,
            crate::live::LiveErrorKind::Timeout
        );
        assert!(
            state
                .log
                .iter()
                .any(|line| line.contains("no reply within"))
        );

        // A late reply for the abandoned id must not apply stale data.
        let notices_before = state.view.notices.len();
        state.worker.inject(Reply {
            id: 1,
            label: "Home reminder".to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::HomeReminder(
                Default::default(),
            )))),
        });
        state.drain_replies();
        assert_eq!(state.view.notices.len(), notices_before);
        assert_eq!(
            state.last_error.as_ref().unwrap().kind,
            crate::live::LiveErrorKind::Timeout
        );
    }

    #[test]
    fn unverified_sso_error_is_a_visible_notice() {
        let mut state = live_state();
        state.begin_sso();
        state.worker.inject(Reply {
            id: 1,
            label: SSO_BEGIN_LABEL.to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Unverified,
                message: "server domain missing".to_owned(),
            }),
        });
        state.drain_replies();
        assert!(!state.sso.pending);
        assert!(!state.is_live());
        assert!(
            state
                .view
                .notices
                .iter()
                .any(|notice| notice.contains("server domain missing"))
        );
    }

    #[tokio::test]
    async fn imported_session_validation_dispatches_roles_and_home() {
        let mut state = live_state();
        state.session.cookie = "nr2Users=imported...crf%3Dtoken".to_owned();
        assert!(state.import_session());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Validate session".to_owned()]
        );
        assert!(!state.session.logged_in);
        assert!(state.status.contains("Validating"));
    }

    #[test]
    fn successful_import_validation_enters_live_with_schedule_rows() {
        let mut state = live_state();
        let refresh = apprewrite_core::api::HomeRefresh {
            finish: apprewrite_core::model::FinishDateTimeInfo::default(),
            card: apprewrite_core::model::CardInfo::default(),
            reminder: apprewrite_core::model::StudentNotificationReminder::default(),
            schedule: vec![apprewrite_core::model::ClassInfo {
                primary_key: "imported-class".to_owned(),
                subject: "DIGITAL FORENSICS".to_owned(),
                start_time: "2026-11-27T06:00Z".to_owned(),
                end_time: "2026-11-27T07:00Z".to_owned(),
                class_type_id: apprewrite_core::model::CLASS_TYPE_IPL,
                ..Default::default()
            }],
        };
        state.worker.inject(Reply {
            id: 1,
            label: "Validate session".to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::HomeRefresh(
                refresh,
            )))),
        });
        state.drain_replies();
        assert!(state.session.logged_in);
        assert!(state.is_live());
        assert_eq!(state.view.classes.len(), 1);
        assert_eq!(state.view.classes[0].subject, "DIGITAL FORENSICS");
        assert!(state.status.contains("imported"));
    }

    #[test]
    fn failed_import_validation_stays_static() {
        let mut state = live_state();
        state.session.cookie = "nr2Users=stale...crf%3Dtoken".to_owned();
        assert!(state.import_session());
        state.worker.inject(Reply {
            id: 1,
            label: "Validate session".to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Server,
                message: "server exception: Support_AppSubmission role required".to_owned(),
            }),
        });
        state.drain_replies();
        assert!(!state.session.logged_in);
        assert!(!state.is_live());
        assert!(state.last_error.is_some());
    }

    /// A fresh launch in a private data directory. Using the real desktop
    /// profile would let another test's saved preferences change this one.
    pub(super) fn fresh_state(tag: &str) -> AppState {
        AppState::new(Some(temp_data_dir(tag)))
    }

    fn temp_data_dir(tag: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-state-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cached_barcode_state(tag: &str, png: &[u8], owner: &str) -> (AppState, std::path::PathBuf) {
        let dir = temp_data_dir(tag);
        let directory = dir.display().to_string();
        crate::storage::write_barcode(&directory, png);
        crate::storage::write_barcode_owner(&directory, owner);
        let mut state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        state.session.live_enabled = true;
        (state, dir)
    }

    #[test]
    fn manual_sign_in_renews_the_automatic_refresh_budget() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.auto_login.refresh_attempted = true;
        state.logout();

        state.session.live_enabled = true;
        state.enter_live("Next Student");
        state.pending.clear();
        state.handle_error(
            "Home refresh",
            LiveError {
                kind: crate::live::LiveErrorKind::Server,
                message: "Student role required".to_owned(),
            },
        );
        assert!(state.auto_login.refresh_attempted);
        assert!(state.auto_login.refreshing);
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);
    }

    #[test]
    fn non_role_error_does_not_refresh_the_session() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.handle_error(
            "Home refresh",
            LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "connection refused".to_owned(),
            },
        );
        assert!(!state.auto_login.refresh_attempted);
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
    }

    #[test]
    fn device_sleep_counts_toward_the_idle_deadline_and_triggers_a_check() {
        let mut state = live_state();
        state.enter_live("Live Student");
        let start = Instant::now();
        let wall = SystemTime::now();
        state.session_health.reset(start);
        state.session_health.last_frame = Some(start);
        state.session_health.last_frame_wall = Some(wall);
        // A check ran just before the screen went off, so the 15 s debounce
        // measured in awake time alone would suppress the resume check.
        state.session_health.started(start);
        state.session_health.finished(start, true);
        let _ = state.worker.take_typed_labels();

        // `Instant` barely moves while the device sleeps for an hour.
        let woke = start + Duration::from_secs(3);
        state.poll_session_health_clock(woke, wall + Duration::from_secs(3600));
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![SESSION_HEALTH_LABEL.to_owned()]
        );

        // The network is still reconnecting: retry quickly, not after 60 s.
        state.worker.inject(Reply {
            id: 1,
            label: SESSION_HEALTH_LABEL.to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "offline".to_owned(),
            }),
        });
        state.drain_replies();
        let wait = state.session_health.repaint_after(Instant::now()).unwrap();
        assert!(wait <= SESSION_HEALTH_RESUME_RETRY);
    }

    #[test]
    fn idle_health_uses_deadlines_preserves_status_and_retries_failures() {
        let mut state = live_state();
        state.enter_live("Live Student");
        let start = Instant::now();
        state.session_health.reset(start);

        // Isolate the periodic deadline from the intentional resume check.
        state.session_health.last_frame =
            Some(start + SESSION_HEALTH_INTERVAL - Duration::from_millis(1));
        state.poll_session_health_at(start + SESSION_HEALTH_INTERVAL - Duration::from_millis(1));
        assert!(state.worker.take_typed_labels().is_empty());
        state.poll_session_health_at(start + SESSION_HEALTH_INTERVAL);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![SESSION_HEALTH_LABEL.to_owned()]
        );
        state.poll_session_health_at(start + SESSION_HEALTH_INTERVAL);
        assert!(
            state.worker.take_typed_labels().is_empty(),
            "an in-flight ping must not be duplicated"
        );

        state.status = "Visible status stays unchanged".to_owned();
        state.last_error = Some(LiveError {
            kind: crate::live::LiveErrorKind::Network,
            message: "unrelated visible error".to_owned(),
        });
        state.worker.inject(Reply {
            id: 1,
            label: SESSION_HEALTH_LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::SessionRoles(
                SessionRoles {
                    roles: vec!["student".to_owned()],
                    names: vec!["Student".to_owned()],
                },
            )))),
        });
        state.drain_replies();
        assert_eq!(state.status, "Visible status stays unchanged");
        assert_eq!(
            state.last_error.as_ref().map(|err| err.message.as_str()),
            Some("unrelated visible error")
        );
        assert!(state.session_health_repaint_after().is_some());

        let retry_start = Instant::now();
        state.session_health.force_due(retry_start);
        state.poll_session_health_at(retry_start);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![SESSION_HEALTH_LABEL.to_owned()]
        );
        state.worker.inject(Reply {
            id: 2,
            label: SESSION_HEALTH_LABEL.to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "offline".to_owned(),
            }),
        });
        state.drain_replies();
        assert_eq!(state.status, "Visible status stays unchanged");
        assert!(!state.auto_login.refresh_attempted);
        let retry = state.session_health.next_due.unwrap();
        assert!(retry > Instant::now());
        assert!(retry <= Instant::now() + SESSION_HEALTH_RETRY);
    }

    #[test]
    fn empty_idle_roles_trigger_the_single_automatic_refresh() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        let now = Instant::now();
        state.session_health.force_due(now);
        state.poll_session_health_at(now);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![SESSION_HEALTH_LABEL.to_owned()]
        );

        state.worker.inject(Reply {
            id: 1,
            label: SESSION_HEALTH_LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::SessionRoles(
                SessionRoles::default(),
            )))),
        });
        state.drain_replies();
        assert!(state.auto_login.refresh_attempted);
        assert!(state.auto_login.refreshing);
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);
        assert!(state.sso.pending);
        assert!(state.last_error.is_none());
    }

    #[test]
    fn healthy_session_rearms_refresh_for_a_later_expiry() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("first expiry");
        assert!(state.auto_login.refreshing);

        state.apply_sso(SsoReply::WebSessionAdopted(
            apprewrite_core::model::UserInfo {
                user_name: "Live Student".to_owned(),
                ..Default::default()
            },
        ));
        assert!(state.auto_login.refresh_attempted);
        assert!(!state.auto_login.refreshing);

        state.apply_typed(
            SESSION_HEALTH_LABEL,
            TypedValue::SessionRoles(SessionRoles {
                roles: vec!["student".to_owned()],
                names: vec!["Student".to_owned()],
            }),
        );
        assert!(!state.auto_login.refresh_attempted);

        state.on_session_expired("later expiry");
        assert!(state.auto_login.refresh_attempted);
        assert!(state.auto_login.refreshing);
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);
    }

    #[test]
    fn refresh_timing_records_adoption_and_stall() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;

        state.on_session_expired("first expiry");
        assert!(state.auto_login.refreshing);
        state.apply_sso(SsoReply::WebSessionAdopted(
            apprewrite_core::model::UserInfo {
                user_name: "Live Student".to_owned(),
                ..Default::default()
            },
        ));
        let adopted = state
            .last_background_refresh()
            .expect("adoption timing recorded");
        assert!(adopted.succeeded);
        assert_eq!(adopted.label(), "session adopted");

        // A second expiry that stalls is measured from the injected clock.
        state.auto_login.refresh_attempted = false;
        state.auto_login.refresh_retry_after = None;
        state.on_session_expired("second expiry");
        let started = state
            .auto_login
            .refresh_started
            .expect("refresh start recorded");
        state.poll_sso_callback_at(started + AUTO_REFRESH_WATCHDOG);
        let stalled = state
            .last_background_refresh()
            .expect("stall timing recorded");
        assert!(!stalled.succeeded);
        assert_eq!(stalled.label(), "no verdict");
        assert_eq!(stalled.took, AUTO_REFRESH_WATCHDOG);
    }

    #[test]
    fn stalled_refresh_is_released_and_retried_after_cooldown() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("first expiry");
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        let started = state
            .auto_login
            .refresh_started
            .expect("refresh start recorded");

        state.poll_sso_callback_at(started + Duration::from_secs(10));
        assert!(
            state.auto_login.refreshing,
            "still inside the watchdog window"
        );

        let stalled = started + AUTO_REFRESH_WATCHDOG;
        state.poll_sso_callback_at(stalled);
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
        assert_eq!(state.status, SESSION_EXPIRED_ACTION);
        assert!(!state.auto_login.may_refresh_at(stalled));
        assert!(
            state
                .auto_login
                .may_refresh_at(stalled + AUTO_REFRESH_BACKOFF[0])
        );
        // The retry is driven by a health check that comes due at that time.
        let wait = state
            .session_health
            .repaint_after(stalled)
            .expect("retry check scheduled");
        assert!(wait <= AUTO_REFRESH_BACKOFF[0]);

        // A second inconclusive refresh waits longer. `on_session_expired`
        // reads the real clock, so move the simulated cooldown into the past
        // instead of waiting 15 s in the test.
        state.auto_login.refresh_retry_after = Some(Instant::now() - AUTO_REFRESH_BACKOFF[0]);
        state.on_session_expired("retry");
        assert!(state.auto_login.refreshing);
        let second = state.auto_login.refresh_started.unwrap() + AUTO_REFRESH_WATCHDOG;
        state.poll_sso_callback_at(second);
        assert!(
            !state
                .auto_login
                .may_refresh_at(second + AUTO_REFRESH_BACKOFF[0])
        );
        assert!(
            state
                .auto_login
                .may_refresh_at(second + AUTO_REFRESH_BACKOFF[1])
        );
    }

    #[test]
    fn direct_saml_refresh_is_on_by_default() {
        let state = live_state();
        assert!(state.settings.direct_saml_refresh);
        assert!(state.direct_saml_refresh());
    }

    #[test]
    fn refresh_without_direct_saml_opens_the_npgo_page() {
        let mut state = live_state();
        state.settings.direct_saml_refresh = false;
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("expiry");
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        assert!(
            state.worker.take_typed_labels().is_empty(),
            "the default refresh mints nothing"
        );
        assert_eq!(
            state.auto_login.refresh_url.as_deref(),
            Some(apprewrite_core::PRODUCTION_BASE)
        );
        assert_eq!(state.last_refresh_source(), Some("NPGo page"));
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);
    }

    #[test]
    fn direct_saml_refresh_opens_the_minted_url() {
        let mut state = live_state();
        state.settings.direct_saml_refresh = true;
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("expiry");
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![LOGIN_URL_LABEL.to_owned()]
        );
        assert!(
            state.auto_login.refresh_url.is_none(),
            "no WebView opens before the mint reply"
        );
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);

        let id = pending_id(&state, LOGIN_URL_LABEL);
        let minted = "https://osapps.np.edu.sg/Users/SAMLLogin.aspx?OriginalURL=%24MSQxMDAw%24";
        state.worker.inject(Reply {
            id,
            label: LOGIN_URL_LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::LoginUrl(
                minted.to_owned(),
            )))),
        });
        state.drain_replies();
        assert_eq!(state.auto_login.refresh_url.as_deref(), Some(minted));
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);
        assert_eq!(
            state.last_refresh_source(),
            Some("SAML entry URL (experimental)")
        );
        assert!(state.auto_login.mint_id.is_none());
        assert!(
            !state.log.iter().any(|line| line.contains("OriginalURL")),
            "the minted query is never logged"
        );
    }

    #[test]
    fn failed_mint_falls_back_to_the_npgo_page() {
        let mut state = live_state();
        state.settings.direct_saml_refresh = true;
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("expiry");
        let id = pending_id(&state, LOGIN_URL_LABEL);
        state.worker.inject(Reply {
            id,
            label: LOGIN_URL_LABEL.to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Timeout,
                message: "mint timed out".to_owned(),
            }),
        });
        state.drain_replies();
        assert_eq!(
            state.auto_login.refresh_url.as_deref(),
            Some(apprewrite_core::PRODUCTION_BASE)
        );
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);
        assert!(
            state.last_error.is_none(),
            "an internal mint failure raises no banner"
        );
    }

    #[test]
    fn silent_mint_falls_back_after_the_deadline_and_ignores_the_late_reply() {
        let mut state = live_state();
        state.settings.direct_saml_refresh = true;
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("expiry");
        let id = pending_id(&state, LOGIN_URL_LABEL);
        let started = state
            .auto_login
            .mint_started
            .expect("mint deadline recorded");

        state.poll_sso_callback_at(started + AUTO_REFRESH_MINT_DEADLINE);
        assert_eq!(
            state.auto_login.refresh_url.as_deref(),
            Some(apprewrite_core::PRODUCTION_BASE)
        );
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        assert!(state.auto_login.mint_id.is_none());
        assert!(!state.pending.contains_key(&id));

        // The minted URL arriving after the fallback must not replace it.
        let minted = "https://osapps.np.edu.sg/Users/SAMLLogin.aspx?OriginalURL=%24MSQxMDAw%24";
        state.worker.inject(Reply {
            id,
            label: LOGIN_URL_LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::LoginUrl(
                minted.to_owned(),
            )))),
        });
        state.drain_replies();
        assert_eq!(
            state.auto_login.refresh_url.as_deref(),
            Some(apprewrite_core::PRODUCTION_BASE)
        );
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
    }

    #[test]
    fn cancel_ignores_a_late_mint_reply() {
        let mut state = live_state();
        state.settings.direct_saml_refresh = true;
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("expiry");
        let id = pending_id(&state, LOGIN_URL_LABEL);
        state.cancel_sso();
        state.auto_login.refreshing = false;
        assert!(!state.sso.pending);
        assert!(state.auto_login.refresh_url.is_none());

        let minted = "https://osapps.np.edu.sg/Users/SAMLLogin.aspx?OriginalURL=%24MSQxMDAw%24";
        state.worker.inject(Reply {
            id,
            label: LOGIN_URL_LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::LoginUrl(
                minted.to_owned(),
            )))),
        });
        state.drain_replies();
        assert!(
            state.auto_login.refresh_url.is_none(),
            "a cancelled refresh never opens a WebView"
        );
        assert!(state.auto_login.mint_id.is_none());
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
    }

    #[test]
    fn sign_out_ignores_a_late_mint_reply() {
        let mut state = live_state();
        state.settings.direct_saml_refresh = true;
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("expiry");
        let id = pending_id(&state, LOGIN_URL_LABEL);
        state.logout();
        assert_eq!(state.screen, Screen::Login);

        let minted = "https://osapps.np.edu.sg/Users/SAMLLogin.aspx?OriginalURL=%24MSQxMDAw%24";
        state.worker.inject(Reply {
            id,
            label: LOGIN_URL_LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::LoginUrl(
                minted.to_owned(),
            )))),
        });
        state.drain_replies();
        assert!(state.auto_login.refresh_url.is_none());
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
        assert!(!state.session.logged_in);
        assert_eq!(state.screen, Screen::Login);
        assert_eq!(state.status, "Signed out.");
    }

    #[test]
    fn unauthorized_and_web_page_replies_count_as_expiry() {
        assert!(is_session_expired_error("unexpected HTTP status 401: "));
        assert!(is_session_expired_error(
            "unexpected HTTP status 403: denied"
        ));
        assert!(is_session_expired_error(&format!(
            "{} (200)",
            apprewrite_core::WEB_PAGE_RESPONSE
        )));
        assert!(is_session_expired_error(
            "server exception x: No role validation found"
        ));
        assert!(!is_session_expired_error(
            "unexpected HTTP status 500: boom"
        ));
        assert!(!is_session_expired_error(
            "request X timed out after 30000 ms"
        ));

        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.handle_error(
            "Home refresh",
            LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "unexpected HTTP status 401: ".to_owned(),
            },
        );
        assert!(state.auto_login.refreshing);
    }

    #[test]
    fn launch_keeps_waiting_for_an_unreadable_jar() {
        let mut state = live_state();
        state.auto_login.enabled = true;
        state.auto_login.launch_refresh = true;
        apprewrite_platform::set_stored_web_session(Some(
            apprewrite_platform::StoredWebSession::JniError("cold start".to_owned()),
        ));
        // Past the readable-jar warm-up but inside the unreadable bound: the
        // single launch attempt must not be spent on a probe failure.
        state.auto_login.warmup_started =
            Some(Instant::now() - AUTO_LOGIN_WARMUP - Duration::from_secs(1));
        poll_launch(&mut state);
        apprewrite_platform::set_stored_web_session(None);
        assert!(!state.auto_login.attempted);
        assert!(state.is_warming());
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
    }

    #[test]
    fn launch_adopts_a_session_that_becomes_readable_after_the_warm_up() {
        let mut state = live_state();
        state.auto_login.enabled = true;
        state.auto_login.launch_refresh = true;
        apprewrite_platform::set_stored_web_session(Some(
            apprewrite_platform::StoredWebSession::NoPlatformHandle,
        ));
        state.auto_login.warmup_started =
            Some(Instant::now() - AUTO_LOGIN_WARMUP - Duration::from_secs(1));
        poll_launch(&mut state);
        assert!(!state.auto_login.attempted);

        // The cookie store becomes readable a moment later: the stored session
        // is adopted instead of falling through to the sign-in screen.
        apprewrite_platform::set_stored_web_session(Some(
            apprewrite_platform::StoredWebSession::Found(apprewrite_platform::WebSession {
                cookies: "nr2Users=stored; ASP.NET_SessionId=x".to_owned(),
                url: String::new(),
                name: None,
            }),
        ));
        state.auto_login.warmup_last_probe = Some(Instant::now() - AUTO_LOGIN_PROBE_INTERVAL);
        poll_launch(&mut state);
        apprewrite_platform::set_stored_web_session(None);
        assert!(state.auto_login.attempted);
        assert!(state.auto_login.restoring);
        assert!(state.sso.pending);
        assert!(!state.auto_login.refreshing);
    }

    #[test]
    fn launch_gives_up_after_the_unreadable_jar_cap() {
        let mut state = live_state();
        state.auto_login.enabled = true;
        state.auto_login.launch_refresh = true;
        apprewrite_platform::set_stored_web_session(Some(
            apprewrite_platform::StoredWebSession::JniError("never ready".to_owned()),
        ));
        state.auto_login.warmup_started =
            Some(Instant::now() - AUTO_LOGIN_UNREADABLE_CAP - Duration::from_secs(1));
        poll_launch(&mut state);
        apprewrite_platform::set_stored_web_session(None);
        assert!(state.auto_login.attempted);
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
        assert!(state.login.message.contains("Couldn't restore"));
    }

    #[test]
    fn launch_without_stored_session_refreshes_in_the_background() {
        let mut state = live_state();
        state.auto_login.enabled = true;
        state.auto_login.launch_refresh = true;
        state.auto_login.warmup_started = Some(Instant::now() - AUTO_LOGIN_WARMUP);
        poll_launch(&mut state);
        assert!(state.auto_login.attempted);
        assert!(state.auto_login.refreshing);
        assert!(state.background_sign_in());
    }

    #[test]
    fn sign_out_disables_launch_refresh() {
        let dir = temp_data_dir("signout-refresh");
        let mut state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        state.enter_live("Live Student");
        assert!(crate::storage::read_auto_login(Some(&dir)));
        state.logout();
        assert!(!state.auto_login.enabled);
        assert!(!crate::storage::read_auto_login(Some(&dir)));

        let mut relaunched = AppState::new_with_worker(Some(dir), Worker::new_recording());
        relaunched.auto_login.launch_refresh = true;
        relaunched.auto_login.warmup_started = Some(Instant::now() - AUTO_LOGIN_WARMUP);
        poll_launch(&mut relaunched);
        assert!(!relaunched.auto_login.refreshing);
        assert!(!relaunched.sso.pending);
    }

    #[test]
    fn refreshed_session_gets_a_prompt_health_check() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("first expiry");
        let before = Instant::now();
        state.apply_sso(SsoReply::WebSessionAdopted(
            apprewrite_core::model::UserInfo {
                user_name: "Live Student".to_owned(),
                ..Default::default()
            },
        ));
        let wait = state
            .session_health
            .repaint_after(before)
            .expect("health check scheduled");
        assert!(wait <= AUTO_REFRESH_CONFIRM + Duration::from_secs(1));
    }

    #[test]
    fn adopted_refresh_without_healthy_proof_does_not_loop() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("first expiry");

        state.apply_sso(SsoReply::WebSessionAdopted(
            apprewrite_core::model::UserInfo {
                user_name: WEB_SESSION_NAME_FALLBACK.to_owned(),
                ..Default::default()
            },
        ));
        assert!(state.auto_login.refresh_attempted);
        assert!(!state.auto_login.refreshing);

        state.on_session_expired("refreshed session still expired");
        assert!(state.auto_login.refresh_attempted);
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
        assert_eq!(state.status, SESSION_EXPIRED_ACTION);
    }

    #[test]
    fn rejected_refresh_adoption_retries_after_the_backoff() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("first expiry");
        assert!(state.auto_login.refreshing);

        // The headless refresh adopted a cookie that never authenticated.
        state.apply_sso(SsoReply::WebSessionAdopted(
            apprewrite_core::model::UserInfo {
                user_name: WEB_SESSION_NAME_FALLBACK.to_owned(),
                ..Default::default()
            },
        ));
        assert!(state.auto_login.refresh_unconfirmed);
        assert!(!state.auto_login.may_refresh_at(Instant::now()));
        state.pending.clear();
        state.worker.take_typed_labels();

        // The confirmation check finds none of the known roles.
        state.apply_typed(
            SESSION_HEALTH_LABEL,
            TypedValue::SessionRoles(SessionRoles::default()),
        );
        let rejected = Instant::now();
        assert!(!state.auto_login.refreshing);
        assert!(!state.auto_login.refresh_unconfirmed);
        assert!(!state.sso.pending);
        assert_eq!(state.status, SESSION_EXPIRED_ACTION);
        assert!(!state.auto_login.may_refresh_at(rejected));
        assert!(
            state
                .auto_login
                .may_refresh_at(rejected + AUTO_REFRESH_BACKOFF[0])
        );
        let wait = state
            .session_health
            .repaint_after(rejected)
            .expect("retry check scheduled");
        assert!(wait <= AUTO_REFRESH_BACKOFF[0]);
        assert!(
            !state
                .log
                .iter()
                .any(|line| line.contains("automatic refresh unavailable"))
        );

        // Another expiry inside the backoff neither refreshes nor pushes the
        // retry out to the full health interval.
        state.apply_typed(
            SESSION_HEALTH_LABEL,
            TypedValue::SessionRoles(SessionRoles::default()),
        );
        assert!(!state.auto_login.refreshing);
        let wait = state
            .session_health
            .repaint_after(Instant::now())
            .expect("retry check still scheduled");
        assert!(wait <= AUTO_REFRESH_BACKOFF[0]);

        // The check that comes due after the backoff is dispatched and its
        // expiry starts the next refresh. `on_session_expired` reads the real
        // clock, so move the cooldown into the past instead of waiting.
        state.poll_session_health_at(rejected + AUTO_REFRESH_BACKOFF[0]);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![SESSION_HEALTH_LABEL.to_owned()]
        );
        state.auto_login.refresh_retry_after = Some(Instant::now() - Duration::from_secs(1));
        state.apply_typed(
            SESSION_HEALTH_LABEL,
            TypedValue::SessionRoles(SessionRoles::default()),
        );
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);

        // A second rejected adoption backs off longer.
        state.apply_sso(SsoReply::WebSessionAdopted(
            apprewrite_core::model::UserInfo {
                user_name: WEB_SESSION_NAME_FALLBACK.to_owned(),
                ..Default::default()
            },
        ));
        state.on_session_expired("rejected again");
        let again = Instant::now();
        assert!(
            !state
                .auto_login
                .may_refresh_at(again + AUTO_REFRESH_BACKOFF[0])
        );
        assert!(
            state
                .auto_login
                .may_refresh_at(again + AUTO_REFRESH_BACKOFF[1])
        );
    }

    #[test]
    fn session_expiry_errors_do_not_redispatch_autoloads() {
        let mut state = live_state();
        // The page refresh path keeps the worker free of the mint request.
        state.settings.direct_saml_refresh = false;
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.on_session_expired("first expiry");
        state.apply_sso(SsoReply::WebSessionAdopted(
            apprewrite_core::model::UserInfo {
                user_name: WEB_SESSION_NAME_FALLBACK.to_owned(),
                ..Default::default()
            },
        ));
        state.worker.take_typed_labels();

        let role_error = |state: &mut AppState, label: &str| {
            let id = pending_id(state, label);
            state.worker.inject(Reply {
                id,
                label: label.to_owned(),
                result: Err(LiveError {
                    kind: crate::live::LiveErrorKind::Server,
                    message: "server exception unknown: Support_AppSubmission role required"
                        .to_owned(),
                }),
            });
            state.drain_replies();
        };
        role_error(&mut state, HOME_REFRESH_LABEL);
        assert!(state.ensure_card());
        role_error(&mut state, CARD_INFO_LABEL);

        // Later frames must not ask the rejected session again.
        for _ in 0..3 {
            assert!(!state.auto_load_home());
            assert!(!state.ensure_card());
        }
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![CARD_INFO_LABEL.to_owned()]
        );
        assert!(!state.auto_login.refreshing);
        assert!(state.auto_login.refresh_retry_after.is_some());

        // The next session entry re-arms the autoloads.
        state.enter_live("Live Student");
        assert!(state.auto_load_home());
    }

    #[test]
    fn expiry_does_not_refresh_while_restoring_or_refreshing() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.auto_login.enabled = true;
        state.auto_login.restoring = true;
        state.on_session_expired("restore in flight");
        assert!(!state.auto_login.refresh_attempted);
        assert!(!state.auto_login.refreshing);

        state.auto_login.restoring = false;
        state.auto_login.refreshing = true;
        state.on_session_expired("refresh in flight");
        assert!(!state.auto_login.refresh_attempted);
        assert!(state.auto_login.refreshing);
    }

    fn inject_card(state: &mut AppState, id: u64, name: &str) {
        let card = apprewrite_core::model::CardInfo {
            student: apprewrite_core::model::StudentInfo {
                name: name.to_owned(),
                ..Default::default()
            },
            ..Default::default()
        };
        state.worker.inject(Reply {
            id,
            label: "Card info".to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::CardInfo(card)))),
        });
    }

    fn inject_home_refresh(
        state: &mut AppState,
        id: u64,
        classes: Vec<apprewrite_core::model::ClassInfo>,
    ) {
        let refresh = apprewrite_core::api::HomeRefresh {
            finish: apprewrite_core::model::FinishDateTimeInfo::default(),
            card: apprewrite_core::model::CardInfo::default(),
            reminder: apprewrite_core::model::StudentNotificationReminder::default(),
            schedule: classes,
        };
        state.worker.inject(Reply {
            id,
            label: "Home refresh".to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::HomeRefresh(
                refresh,
            )))),
        });
    }

    fn barcode_png(color: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba(color));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn barcode_value(png: &[u8]) -> Value {
        use base64::Engine as _;
        Value::String(base64::engine::general_purpose::STANDARD.encode(png))
    }

    fn card_for(
        student_id: &str,
        student_number: &str,
        name: &str,
        barcode: Option<&[u8]>,
    ) -> apprewrite_core::model::CardInfo {
        apprewrite_core::model::CardInfo {
            student: apprewrite_core::model::StudentInfo {
                student_id: student_id.to_owned(),
                student_number: student_number.to_owned(),
                name: name.to_owned(),
                student_barcode: barcode.map(barcode_value),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn apply_card(state: &mut AppState, card: apprewrite_core::model::CardInfo) {
        state.apply_typed("Card info", TypedValue::CardInfo(card));
    }

    fn pending_id(state: &AppState, label: &str) -> u64 {
        state
            .pending
            .iter()
            .find(|(_, call)| call.label == label)
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("no pending call labelled {label}"))
    }

    /// Fail the outstanding call with `label` the way the worker does: an `Err`
    /// reply that reaches `drain_replies`.
    fn fail_pending(state: &mut AppState, label: &str) {
        let id = pending_id(state, label);
        state.worker.inject(Reply {
            id,
            label: label.to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "offline".to_owned(),
            }),
        });
        state.drain_replies();
    }

    #[test]
    fn nameless_card_info_starts_exactly_one_automatic_refresh() {
        let mut state = live_state();
        state.enter_live(WEB_SESSION_NAME_FALLBACK);
        assert!(state.view.student.name.is_empty());
        assert!(state.auto_login.may_refresh());

        inject_card(&mut state, 1, "");
        state.drain_replies();
        assert!(state.auto_login.refresh_attempted);
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
        assert_eq!(state.status, SESSION_EXPIRED_REFRESHING);

        // A second degraded reply must not queue another refresh.
        inject_card(&mut state, 2, "");
        state.drain_replies();
        assert!(state.auto_login.refresh_attempted);
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
    }

    #[test]
    fn card_info_with_a_real_name_does_not_refresh() {
        let mut state = live_state();
        state.enter_live(WEB_SESSION_NAME_FALLBACK);
        inject_card(&mut state, 1, "Real Student");
        state.drain_replies();
        assert_eq!(state.view.student.name, "Real Student");
        assert!(!state.auto_login.refresh_attempted);
        assert!(!state.auto_login.refreshing);
        assert!(!state.sso.pending);
    }

    #[test]
    fn nameless_empty_home_refresh_starts_the_transparent_refresh() {
        let mut state = live_state();
        state.enter_live(WEB_SESSION_NAME_FALLBACK);
        inject_home_refresh(&mut state, 1, vec![]);
        state.drain_replies();
        assert!(state.auto_login.refresh_attempted);
        assert!(state.auto_login.refreshing);
        assert!(state.sso.pending);
    }

    #[test]
    fn empty_home_refresh_with_identity_neither_refreshes_nor_notices() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.view.student.name = "Live Student".to_owned();
        inject_home_refresh(&mut state, 1, vec![]);
        state.drain_replies();

        assert!(!state.auto_login.refresh_attempted);
        assert!(!state.auto_login.refreshing);
        assert!(
            !state
                .view
                .notices
                .iter()
                .any(|notice| notice.contains("returned 0 classes (empty list)")),
            "{:?}",
            state.view.notices
        );
        assert!(
            state
                .log
                .iter()
                .any(|line| line.contains("returned 0 classes (empty list)")),
            "the empty result stays visible in Diagnostics"
        );
    }

    #[test]
    fn opening_a_timetable_modal_closes_the_other_two() {
        let mut state = live_state();
        state.open_export_modal();
        assert!(state.export_open && !state.add_open && !state.import_open);
        state.open_import_modal();
        assert!(state.import_open && !state.add_open && !state.export_open);
        state.open_add_modal();
        assert!(state.add_open && !state.import_open && !state.export_open);
        state.open_saved_list();
        assert!(state.saved_list_open && !state.add_open && !state.import_open);
        state.open_add_modal();
        assert!(state.add_open && !state.saved_list_open);
    }

    #[test]
    fn ensure_card_loads_once_and_resets_for_a_new_live_session() {
        let mut state = live_state();
        state.enter_live("Live Student");
        assert!(state.ensure_card());
        assert!(!state.ensure_card());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Card info".to_owned()]
        );

        state.logout();
        assert!(!state.card_auto_loaded);
        state.session.live_enabled = true;
        state.enter_live("Next Student");
        state.pending.clear();
        assert!(state.ensure_card());
        assert!(!state.ensure_card());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Card info".to_owned()]
        );
    }

    #[test]
    fn per_screen_autoload_guards_fire_once_and_reset_on_a_new_session() {
        let mut state = live_state();
        state.enter_live("Live Student");
        assert!(state.auto_load_home());
        assert!(!state.auto_load_home());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Home refresh".to_owned()]
        );
        state.pending.clear();

        assert!(state.auto_load_timetable());
        assert!(!state.auto_load_timetable());
        state.pending.clear();
        assert!(state.auto_load_exams());
        assert!(!state.auto_load_exams());
        state.pending.clear();
        assert!(state.auto_load_balance());
        assert!(!state.auto_load_balance());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![
                "Timetable schedule".to_owned(),
                "Exam results".to_owned(),
                "Balance".to_owned()
            ]
        );

        state.logout();
        state.session.live_enabled = true;
        state.enter_live("Next Student");
        state.pending.clear();
        assert!(state.auto_load_home());
        state.pending.clear();
        assert!(state.auto_load_timetable());
        state.pending.clear();
        assert!(state.auto_load_exams());
        state.pending.clear();
        assert!(state.auto_load_balance());
    }

    #[test]
    fn modules_and_notifications_autoload_once_per_live_session() {
        let mut state = live_state();
        state.enter_live("Live Student");

        state.navigate(Screen::Modules);
        assert!(state.auto_load_modules());
        assert!(!state.auto_load_modules());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Module list".to_owned(), "Term period".to_owned()]
        );

        state.pending.clear();
        state.navigate(Screen::Notifications);
        assert!(state.auto_load_notifications());
        assert!(!state.auto_load_notifications());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec![
                "Notification page".to_owned(),
                "Notification block check".to_owned()
            ]
        );

        state.logout();
        state.navigate(Screen::Modules);
        assert!(!state.auto_load_modules());
        state.navigate(Screen::Notifications);
        assert!(!state.auto_load_notifications());
    }

    #[test]
    fn failed_autoload_rearms_each_guard_for_a_later_frame() {
        let mut state = live_state();
        state.enter_live("Live Student");

        assert!(state.auto_load_home());
        assert!(
            !state.auto_load_home(),
            "an outstanding request suppresses a duplicate"
        );
        state.worker.take_typed_labels();
        fail_pending(&mut state, HOME_REFRESH_LABEL);
        assert!(!state.home_auto_loaded);
        assert!(state.auto_load_home(), "Home retries after a failure");
        state.worker.take_typed_labels();
        state.pending.clear();

        assert!(state.auto_load_timetable());
        state.worker.take_typed_labels();
        fail_pending(&mut state, TIMETABLE_SCHEDULE_LABEL);
        assert!(state.auto_load_timetable());
        state.worker.take_typed_labels();
        state.pending.clear();

        state.navigate(Screen::Modules);
        assert!(state.auto_load_modules());
        state.worker.take_typed_labels();
        fail_pending(&mut state, MODULE_LIST_LABEL);
        // The sibling Term period call is still outstanding; de-duplication
        // holds until it settles.
        assert!(!state.auto_load_modules());
        state.pending.clear();
        assert!(state.auto_load_modules());
        state.worker.take_typed_labels();
        state.pending.clear();

        state.navigate(Screen::Exams);
        assert!(state.auto_load_exams());
        state.worker.take_typed_labels();
        fail_pending(&mut state, EXAM_RESULTS_LABEL);
        assert!(state.auto_load_exams());
        state.worker.take_typed_labels();
        state.pending.clear();

        state.navigate(Screen::Balance);
        assert!(state.auto_load_balance());
        state.worker.take_typed_labels();
        fail_pending(&mut state, BALANCE_LABEL);
        assert!(state.auto_load_balance());
        state.worker.take_typed_labels();
        state.pending.clear();

        state.navigate(Screen::Notifications);
        assert!(state.auto_load_notifications());
        state.worker.take_typed_labels();
        fail_pending(&mut state, NOTIFICATION_PAGE_LABEL);
        assert!(!state.auto_load_notifications());
        state.pending.clear();
        assert!(state.auto_load_notifications());
        state.worker.take_typed_labels();
        state.pending.clear();

        state.navigate(Screen::Home);
        assert!(state.ensure_card());
        state.worker.take_typed_labels();
        fail_pending(&mut state, CARD_INFO_LABEL);
        assert!(!state.card_auto_loaded);
        assert!(state.ensure_card());
        state.worker.take_typed_labels();
        state.pending.clear();

        assert!(state.auto_load_oal());
        state.worker.take_typed_labels();
        fail_pending(&mut state, OAL_CLASSES_LABEL);
        assert!(!state.oal_auto_loaded);
        assert!(!state.oal_loading);
        assert!(state.auto_load_oal());
        state.worker.take_typed_labels();
        state.pending.clear();

        assert!(state.load_module_attendance("m1"));
        state.worker.take_typed_labels();
        fail_pending(&mut state, "Module attendance m1");
        assert_eq!(state.module_attendance_loaded, None);
        assert!(state.load_module_attendance("m1"));
        state.worker.take_typed_labels();
        state.pending.clear();
    }

    #[test]
    fn successful_empty_autoload_does_not_rearm_the_guard() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.view.student.name = "Live Student".to_owned();

        assert!(state.auto_load_home());
        let id = pending_id(&state, HOME_REFRESH_LABEL);
        inject_home_refresh(&mut state, id, vec![]);
        state.drain_replies();
        assert!(state.home_auto_loaded);
        assert!(
            !state.auto_load_home(),
            "an empty success must not start a retry loop"
        );

        assert!(state.ensure_card());
        let id = pending_id(&state, CARD_INFO_LABEL);
        state.worker.inject(Reply {
            id,
            label: CARD_INFO_LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::CardInfo(
                card_for("S1", "N1", "Live Student", None),
            )))),
        });
        state.drain_replies();
        assert!(state.card_auto_loaded);
        assert!(!state.ensure_card());
    }

    #[test]
    fn auto_login_cookie_allowlist_is_apprewrite_only() {
        assert_eq!(
            apprewrite_platform::NPGO_AUTH_COOKIES,
            &["nr1Users", "nr2Users", "ASP.NET_SessionId", "Users.sid"]
        );
        assert!(
            !apprewrite_platform::NPGO_AUTH_COOKIES
                .iter()
                .any(|name| name.to_lowercase().contains("microsoft"))
        );
        assert!(is_role_error("Support_AppSubmission role required"));
        assert!(!is_role_error("connection refused"));
    }

    #[test]
    fn successful_sign_in_persists_the_auto_login_preference() {
        let dir = temp_data_dir("success");
        crate::storage::write_auto_login(Some(&dir), false);
        let mut state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        assert!(!state.auto_login.enabled);

        state.enter_live("Live Student");
        assert!(state.auto_login.enabled);
        assert!(!state.auto_login.refreshing);
        assert_eq!(
            std::fs::read_to_string(dir.join("auto_login.flag")).unwrap(),
            "1"
        );
    }

    fn timetable_state(tag: &str) -> (AppState, std::path::PathBuf) {
        let dir = temp_data_dir(tag);
        let state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        (state, dir)
    }

    fn custom_class(key: &str, date: &str, subject: &str) -> UiClass {
        UiClass {
            key: key.to_owned(),
            date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
            subject: subject.to_owned(),
            location: "BLK 1".to_owned(),
            start: "09:00".to_owned(),
            end: "10:00".to_owned(),
            kind: ClassKind::Custom,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: false,
        }
    }

    fn weekly_class(key: &str, date: &str, subject: &str) -> UiClass {
        UiClass {
            repeat_weekly: true,
            ..custom_class(key, date, subject)
        }
    }

    fn live_schedule_class(key: &str) -> apprewrite_core::model::ClassInfo {
        apprewrite_core::model::ClassInfo {
            primary_key: key.to_owned(),
            subject: "Cyber Ops".to_owned(),
            location: "BLK 1".to_owned(),
            start_time: "2026-11-25T09:00:00".to_owned(),
            end_time: "2026-11-25T10:00:00".to_owned(),
            class_type_id: apprewrite_core::model::CLASS_TYPE_IPL,
            ..Default::default()
        }
    }

    fn fill_add_form(state: &mut AppState, subject: &str, weekday: Option<u8>) {
        state.add_form.subject = subject.to_owned();
        state.add_form.weekday = weekday;
        state.add_form.start = "09:00".to_owned();
        state.add_form.end = "10:00".to_owned();
        state.add_form.blk = "1".to_owned();
        state.add_form.unit = "01-02".to_owned();
    }

    fn current_week_day(offset: i64) -> NaiveDate {
        let today = Local::now().date_naive();
        let monday =
            today - chrono::Duration::days(i64::from(today.weekday().num_days_from_monday()));
        monday + chrono::Duration::days(offset)
    }

    #[test]
    fn add_class_validation_rejects_bad_input_and_stores_a_weekly_weekday() {
        let (mut state, dir) = timetable_state("add-validation");

        state.add_form.subject = "   ".to_owned();
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", None);
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", Some(5));
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", Some(0));
        state.add_form.start = "9:00".to_owned();
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", Some(0));
        state.add_form.end = "08:00".to_owned();
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", Some(0));
        state.add_form.blk = "1234".to_owned();
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", Some(0));
        state.add_form.blk = "3a".to_owned();
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", Some(0));
        state.add_form.unit = "4-02".to_owned();
        assert!(state.add_custom_class().is_err());
        fill_add_form(&mut state, "Industrial Automation", Some(0));
        state.add_form.unit = "04/02".to_owned();
        assert!(state.add_custom_class().is_err());
        assert!(
            state.custom_classes.is_empty(),
            "nothing is added on failure"
        );

        fill_add_form(&mut state, "Industrial Automation", Some(0));
        state.add_form.blk = "37".to_owned();
        state.add_form.unit = "04-02".to_owned();
        state.add_open = true;
        state.add_custom_class().unwrap();
        assert!(!state.add_open);
        assert_eq!(state.custom_classes.len(), 1);
        assert_eq!(state.custom_classes[0].kind, ClassKind::Custom);
        assert_eq!(state.custom_classes[0].subject, "Industrial Automation");
        assert_eq!(state.custom_classes[0].location, "BLK 37 # 04-02");
        assert!(state.custom_classes[0].repeat_weekly);
        assert_eq!(state.custom_classes[0].date, current_week_day(0));
        assert_eq!(
            apprewrite_api::model::location_parts(&state.custom_classes[0].location),
            Some(("BLK 37".to_owned(), "# 04-02".to_owned()))
        );
        let first_key = state.custom_classes[0].key.clone();

        // The same subject and slot gets a fresh key, never a duplicate.
        fill_add_form(&mut state, "Industrial Automation", Some(4));
        state.add_custom_class().unwrap();
        assert_eq!(state.custom_classes.len(), 2);
        assert_ne!(state.custom_classes[1].key, first_key);
        assert!(state.custom_classes[1].repeat_weekly);
        assert_eq!(state.custom_classes[1].date, current_week_day(4));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exported_timetable_is_one_week_and_imports_into_the_saved_library() {
        let (mut state, dir) = timetable_state("export");
        let date = |offset: i64| current_week_day(offset).format("%Y-%m-%d").to_string();
        state.custom_classes = vec![
            custom_class("mon", &date(0), "Monday class"),
            custom_class("fri", &date(4), "Friday class"),
            custom_class("sat", &date(5), "Saturday class"),
            custom_class("past", &date(-3), "Past class"),
            custom_class("next", &date(7), "Next week class"),
        ];
        let today = Local::now().date_naive();
        let json = state.export_timetable_json_for_week("2026-11-25T00:00:00Z", today);
        let payload: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(payload["format"], TIMETABLE_FORMAT);
        assert_eq!(payload["version"], TIMETABLE_VERSION);
        assert_eq!(payload["owner"], storage::TIMETABLE_OWNER_FALLBACK);
        assert_eq!(payload["exported_at"], "2026-11-25T00:00:00Z");
        let exported = payload["classes"].as_array().unwrap();
        assert_eq!(exported.len(), 2, "only the current Mon–Fri week");
        let subjects: Vec<&str> = exported
            .iter()
            .filter_map(|class| class["subject"].as_str())
            .collect();
        assert_eq!(subjects, vec!["Monday class", "Friday class"]);

        let (mut other, other_dir) = timetable_state("import-wrapper");
        other.import_text = json.clone();
        let (owner, count) = other.import_timetable_from_text().unwrap();
        assert_eq!(count, 2);
        assert_eq!(owner, storage::TIMETABLE_OWNER_FALLBACK);
        assert_eq!(other.saved_timetables.len(), 1);
        assert_eq!(other.saved_timetables[0].classes.len(), 2);
        assert!(
            other.home_classes().is_empty(),
            "a saved person never replaces the student's own board"
        );
        assert!(!other.import_open);
        assert_eq!(other.status, "Imported 2 classes from NPGo user");

        // Re-importing the same owner replaces that entry in place.
        let replacement = json!({
            "format": TIMETABLE_FORMAT,
            "version": TIMETABLE_VERSION,
            "owner": storage::TIMETABLE_OWNER_FALLBACK,
            "classes": [serde_json::to_value(&state.custom_classes[0]).unwrap()],
        });
        other.import_text = replacement.to_string();
        assert_eq!(other.import_timetable_from_text().unwrap().1, 1);
        assert_eq!(other.saved_timetables.len(), 1);
        assert_eq!(other.saved_timetables[0].classes.len(), 1);

        let array = serde_json::to_string(&state.custom_classes).unwrap();
        let mut bare =
            AppState::new_with_worker(Some(temp_data_dir("import-bare")), Worker::new_recording());
        bare.import_text = array;
        assert_eq!(bare.import_timetable_from_text().unwrap().1, 5);
        assert_eq!(bare.saved_timetables.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(other_dir);
    }

    #[test]
    fn weekly_custom_class_projects_to_its_weekday_without_duplicates() {
        let (mut state, dir) = timetable_state("weekly-projection");
        state.custom_classes = vec![weekly_class("weekly-1", "2026-11-04", "Cyber Ops")];

        // The anchor Wednesday is not in the current week, so it projects to
        // this week's Wednesday exactly once.
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let current = state.home_classes_at(today);
        assert_eq!(current.len(), 1);
        assert_eq!(
            current[0].date,
            NaiveDate::from_ymd_opt(2026, 11, 25).unwrap()
        );
        assert_eq!(current[0].subject, "Cyber Ops");

        // One week later it moves with the calendar, still exactly once.
        let next_week = state.home_classes_at(today + chrono::Duration::days(7));
        assert_eq!(next_week.len(), 1);
        assert_eq!(
            next_week[0].date,
            NaiveDate::from_ymd_opt(2026, 12, 2).unwrap()
        );

        // An anchor already in the current week is the same occurrence; it is
        // not pushed a second time.
        state.custom_classes = vec![weekly_class("weekly-1", "2026-11-25", "Cyber Ops")];
        let anchor_week = state.home_classes_at(today);
        assert_eq!(anchor_week.len(), 1);
        assert_eq!(anchor_week[0].date, today);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn weekly_custom_class_moves_to_next_week_on_saturday() {
        let (mut state, dir) = timetable_state("weekly-weekend");
        state.custom_classes = vec![weekly_class("weekly-1", "2026-11-04", "Cyber Ops")];

        // Saturday 28 Nov: the next board is the week of Monday 30 Nov, so a
        // Wednesday class belongs on 2 Dec rather than the finished 25 Nov.
        let saturday = NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
        let classes = state.home_classes_at(saturday);
        assert_eq!(classes.len(), 1);
        assert_eq!(
            classes[0].date,
            NaiveDate::from_ymd_opt(2026, 12, 2).unwrap()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_one_off_custom_classes_stay_on_their_stored_date() {
        let (mut state, dir) = timetable_state("weekly-legacy");
        state.custom_classes = vec![custom_class("one-off", "2026-11-04", "One-off class")];

        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let current = state.home_classes_at(today);
        assert_eq!(current.len(), 1);
        assert_eq!(
            current[0].date,
            NaiveDate::from_ymd_opt(2026, 11, 4).unwrap(),
            "a one-off row keeps its anchor date instead of moving into this week"
        );
        assert!(!apprewrite_api::model::class_occurs_on(&current[0], today));
        assert!(apprewrite_api::model::class_occurs_on(
            &current[0],
            NaiveDate::from_ymd_opt(2026, 11, 4).unwrap()
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deleting_a_weekly_class_removes_every_future_occurrence() {
        let (mut state, dir) = timetable_state("weekly-delete");
        state.custom_classes = vec![weekly_class("weekly-1", "2026-11-04", "Cyber Ops")];
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        assert_eq!(state.home_classes_at(today).len(), 1);

        assert!(state.delete_custom_class("weekly-1"));
        assert!(state.home_classes_at(today).is_empty());
        assert!(
            state
                .home_classes_at(today + chrono::Duration::days(7))
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recurring_class_exports_once_in_the_current_week() {
        let (mut state, dir) = timetable_state("weekly-export");
        state.custom_classes = vec![weekly_class("weekly-1", "2026-10-28", "Cyber Ops")];
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let json = state.export_timetable_json_for_week("2026-11-25T00:00:00Z", today);
        let payload: Value = serde_json::from_str(&json).unwrap();
        let exported = payload["classes"].as_array().unwrap();
        assert_eq!(exported.len(), 1, "exactly one projected occurrence");
        assert_eq!(exported[0]["subject"], "Cyber Ops");
        assert_eq!(exported[0]["date"], "2026-11-25");
        assert_eq!(exported[0]["repeat_weekly"], true);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recurring_class_round_trips_through_export_and_import() {
        let (mut state, dir) = timetable_state("weekly-roundtrip");
        state.custom_classes = vec![weekly_class("weekly-1", "2026-10-28", "Cyber Ops")];
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let exported = state.export_timetable_json_for_week("2026-11-25T00:00:00Z", today);

        let (mut imported, imported_dir) = timetable_state("weekly-roundtrip-import");
        imported.import_text = exported;
        assert_eq!(imported.import_timetable_from_text().unwrap().1, 1);

        let class = imported.saved_timetables[0].classes[0].clone();
        assert!(class.repeat_weekly);
        assert_eq!(class.date, today, "export projects onto the current week");
        assert!(apprewrite_api::model::class_occurs_on(
            &class,
            today + chrono::Duration::days(7)
        ));
        assert_eq!(
            apprewrite_api::model::class_on_date(&class, today + chrono::Duration::days(7))
                .unwrap()
                .date,
            today + chrono::Duration::days(7)
        );

        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(imported_dir);
    }

    #[test]
    fn saved_weekly_class_appears_today_when_the_weekday_matches() {
        let (mut state, dir) = timetable_state("weekly-saved");
        let today = Local::now().date_naive();
        let anchor = today - chrono::Duration::days(21);
        state.saved_timetables = vec![SavedTimetable {
            id: "saved-1".to_owned(),
            owner: "Other Student".to_owned(),
            classes: vec![UiClass {
                repeat_weekly: true,
                ..custom_class("saved-class", &anchor.to_string(), "Cyber Ops")
            }],
            saved_at: "2026-11-25T00:00:00Z".to_owned(),
        }];
        let class = &state.saved_timetables[0].classes[0];
        assert!(apprewrite_api::model::class_occurs_on(class, today));
        assert_eq!(
            apprewrite_api::model::class_on_date(class, today)
                .unwrap()
                .date,
            today
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn live_class_details_are_requested_once_then_served_from_cache() {
        use apprewrite_core::model::{ClassDetails, StaffInfo};

        let mut state = live_state();
        state.enter_live("Live Student");
        state.apply_typed(
            "Home schedule",
            TypedValue::UserSchedule(vec![live_schedule_class("class-1")]),
        );
        let class = state.view.classes[0].clone();

        state.open_timetable_detail(class.clone());
        assert_eq!(
            state
                .timetable_selected
                .as_ref()
                .map(|row| row.key.as_str()),
            Some("class-1")
        );
        assert_eq!(
            state.class_details.get("class-1"),
            Some(&ClassDetailsState::Pending)
        );
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Class details".to_owned()]
        );

        // Reopening while the request is in flight queues nothing new.
        state.timetable_selected = None;
        state.open_timetable_detail(class.clone());
        assert!(state.worker.take_typed_labels().is_empty());

        state.apply_typed(
            "Class details",
            TypedValue::ClassDetails {
                key: "class-1".to_owned(),
                details: ClassDetails {
                    staff_info: vec![
                        StaffInfo {
                            staff_name: "Ms Ada Lee".to_owned(),
                            staff_email: "ada.lee@np.edu.sg".to_owned(),
                        },
                        StaffInfo {
                            staff_name: "Mr Bo Tan".to_owned(),
                            staff_email: "bo.tan@np.edu.sg".to_owned(),
                        },
                    ],
                    ..Default::default()
                },
            },
        );
        let Some(ClassDetailsState::Loaded(teachers)) = state.class_details.get("class-1") else {
            panic!("teacher list was not cached");
        };
        assert_eq!(teachers.len(), 2);
        assert_eq!(teachers[0].name, "Ms Ada Lee");
        assert_eq!(teachers[1].email, "bo.tan@np.edu.sg");

        // A cached success never repeats the call, even after reopening.
        state.timetable_selected = None;
        state.open_timetable_detail(class);
        assert!(state.worker.take_typed_labels().is_empty());
    }

    #[test]
    fn timetable_tests_open_requests_once_and_reuses_the_cached_result() {
        use apprewrite_core::model::{CLASS_TYPE_CT, CLASS_TYPE_EXAM, StudentTests};

        let mut state = live_state();
        state.enter_live("Live Student");
        assert!(!state.timetable_tests_open);

        state.show_timetable_tests();
        assert!(state.timetable_tests_open);
        assert!(state.timetable_tests_loading);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["CT & Exam".to_owned()]
        );

        // Leaving and returning while the request is in flight queues nothing.
        state.show_timetable_tab();
        assert!(!state.timetable_tests_open);
        state.show_timetable_tests();
        assert!(state.timetable_tests_open && state.timetable_tests_loading);
        assert!(state.worker.take_typed_labels().is_empty());

        let mut ct = live_schedule_class("ct-1");
        ct.class_type_id = CLASS_TYPE_CT;
        let mut exam = live_schedule_class("exam-1");
        exam.class_type_id = CLASS_TYPE_EXAM;
        state.apply_typed(
            "CT & Exam",
            TypedValue::TimetableTests(StudentTests {
                is_exam_released: true,
                is_ct_released: false,
                ct_list: vec![ct],
                exam_list: vec![exam],
            }),
        );
        assert!(!state.timetable_tests_loading);
        assert!(state.timetable_tests_error.is_none());
        let tests = state.timetable_tests.as_ref().unwrap();
        assert_eq!(tests.tests.len(), 2);
        assert_eq!(tests.tests[0].kind, ClassKind::CommonTest);
        assert_eq!(tests.tests[1].kind, ClassKind::Exam);
        assert!(!tests.ct_released && tests.exam_released);

        // A cached success never repeats the call, even after reopening.
        state.show_timetable_tab();
        state.show_timetable_tests();
        assert!(state.timetable_tests_open);
        assert!(state.worker.take_typed_labels().is_empty());
        assert_eq!(state.timetable_tests.as_ref().unwrap().tests.len(), 2);
    }

    #[test]
    fn timetable_refresh_retries_the_open_ct_and_exam_panel() {
        use apprewrite_core::model::StudentTests;

        let mut state = live_state();
        state.enter_live("Live Student");
        state.screen = Screen::Timetable;
        state.show_timetable_tests();
        let _ = state.worker.take_typed_labels();
        state.apply_typed(
            "CT & Exam",
            TypedValue::TimetableTests(StudentTests::default()),
        );
        assert!(state.timetable_tests.is_some());

        state.refresh_current_screen();

        let labels = state.worker.take_typed_labels();
        assert!(labels.contains(&TIMETABLE_SCHEDULE_LABEL.to_owned()));
        assert!(
            labels.contains(&"CT & Exam".to_owned()),
            "pull-to-refresh must re-check the visible panel"
        );
    }

    #[test]
    fn timetable_tests_error_is_inline_and_retryable() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.show_timetable_tests();
        let _ = state.worker.take_typed_labels();
        let status_before = state.status.clone();

        let id = *state.pending.keys().next().expect("tests request");
        state.worker.inject(Reply {
            id,
            label: "CT & Exam".to_owned(),
            result: Err(crate::live::LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "offline".to_owned(),
            }),
        });
        state.drain_replies();

        assert!(!state.timetable_tests_loading);
        assert_eq!(state.timetable_tests_error.as_deref(), Some("offline"));
        assert!(
            state.last_error.is_none(),
            "a panel failure must not raise the global error banner"
        );
        assert_eq!(
            state.status, status_before,
            "the week board status must not be overwritten"
        );

        // Reopening reuses the cached failure; only Retry requests again.
        state.show_timetable_tab();
        state.show_timetable_tests();
        assert!(state.worker.take_typed_labels().is_empty());
        state.retry_timetable_tests();
        assert!(state.timetable_tests_loading);
        assert!(state.timetable_tests_error.is_none());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["CT & Exam".to_owned()]
        );
    }

    #[test]
    fn timetable_tests_drop_rows_that_later_appear_on_the_board() {
        use apprewrite_core::model::{CLASS_TYPE_CT, StudentTests};

        let mut state = live_state();
        state.enter_live("Live Student");
        state.show_timetable_tests();
        let _ = state.worker.take_typed_labels();

        let mut ct = live_schedule_class("ct-1");
        ct.class_type_id = CLASS_TYPE_CT;
        let today = Local::now().date_naive();
        let weekday = today.weekday().num_days_from_monday();
        let projection = if weekday >= 5 {
            today + chrono::Duration::days(i64::from(7 - weekday))
        } else {
            today
        };
        let monday = projection
            - chrono::Duration::days(i64::from(projection.weekday().num_days_from_monday()));
        let visible = monday + chrono::Duration::days(1);
        ct.start_time = format!("{visible}T09:00:00");
        ct.end_time = format!("{visible}T10:00:00");
        state.apply_typed(
            "CT & Exam",
            TypedValue::TimetableTests(StudentTests {
                ct_list: vec![ct.clone()],
                ..Default::default()
            }),
        );
        assert_eq!(state.timetable_tests.as_ref().unwrap().tests.len(), 1);

        // The board arrived after the panel: it keeps the only copy.
        state.apply_typed("Home schedule", TypedValue::UserSchedule(vec![ct]));
        assert_eq!(state.view.classes.len(), 1);
        assert!(state.timetable_tests.as_ref().unwrap().tests.is_empty());
    }

    #[test]
    fn timetable_tests_keep_a_ct_next_week_when_the_schedule_lists_it() {
        use apprewrite_core::model::{CLASS_TYPE_CT, StudentTests};

        let mut state = live_state();
        state.enter_live("Live Student");
        let today = Local::now().date_naive();
        let weekday = today.weekday().num_days_from_monday();
        let projection = if weekday >= 5 {
            today + chrono::Duration::days(i64::from(7 - weekday))
        } else {
            today
        };
        let monday = projection
            - chrono::Duration::days(i64::from(projection.weekday().num_days_from_monday()));
        let after_visible = monday + chrono::Duration::days(7);
        let mut ct = live_schedule_class("ct-next");
        ct.class_type_id = CLASS_TYPE_CT;
        ct.start_time = format!("{after_visible}T09:00:00");
        ct.end_time = format!("{after_visible}T10:00:00");

        state.apply_typed(
            "CT & Exam",
            TypedValue::TimetableTests(StudentTests {
                is_ct_released: true,
                ct_list: vec![ct.clone()],
                ..Default::default()
            }),
        );
        state.apply_typed("Home schedule", TypedValue::UserSchedule(vec![ct]));

        assert_eq!(state.view.classes.len(), 1);
        assert_eq!(
            state.timetable_tests.as_ref().unwrap().tests.len(),
            1,
            "next week's CT is not on the visible board"
        );
    }

    #[test]
    fn oal_classes_load_once_and_join_the_main_board_even_with_a_schedule() {
        use apprewrite_core::model::CLASS_TYPE_OAL;

        let mut state = live_state();
        state.enter_live("Live Student");
        // A loaded schedule must not suppress the independent OAL read.
        state.apply_typed(
            "Home schedule",
            TypedValue::UserSchedule(vec![live_schedule_class("ipl-1")]),
        );
        assert_eq!(state.view.classes.len(), 1);

        assert!(state.auto_load_oal());
        assert!(state.oal_loading);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["OAL classes".to_owned()]
        );
        assert!(!state.auto_load_oal(), "one read per live session");
        assert!(state.worker.take_typed_labels().is_empty());

        let mut oal = live_schedule_class("oal-1");
        oal.class_type_id = CLASS_TYPE_OAL;
        state.apply_typed("OAL classes", TypedValue::OalClasses(vec![oal.clone()]));
        assert!(!state.oal_loading);
        assert_eq!(state.view.classes.len(), 2);
        let row = state
            .view
            .classes
            .iter()
            .find(|class| class.key == "oal-1")
            .expect("OAL row on the board");
        assert_eq!(row.kind, ClassKind::Oal);

        let reference = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        state.settings.show_oal = false;
        let visible = state.home_classes_at(reference);
        assert_eq!(visible.len(), 1);
        assert!(visible.iter().all(|class| class.kind != ClassKind::Oal));
        state.settings.show_oal = true;
        assert_eq!(state.home_classes_at(reference).len(), 2);

        // An overlapping reply cannot duplicate an existing key.
        state.apply_typed("OAL classes", TypedValue::OalClasses(vec![oal]));
        assert_eq!(state.view.classes.len(), 2);
    }

    #[test]
    fn oal_failure_leaves_the_class_board_untouched() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.apply_typed(
            "Home schedule",
            TypedValue::UserSchedule(vec![live_schedule_class("ipl-1")]),
        );
        let status_before = state.status.clone();

        assert!(state.auto_load_oal());
        let _ = state.worker.take_typed_labels();
        let id = *state.pending.keys().next().expect("OAL request");
        state.worker.inject(Reply {
            id,
            label: "OAL classes".to_owned(),
            result: Err(crate::live::LiveError {
                kind: crate::live::LiveErrorKind::Network,
                message: "offline".to_owned(),
            }),
        });
        state.drain_replies();

        assert!(!state.oal_loading);
        assert_eq!(state.view.classes.len(), 1);
        assert_eq!(state.status, status_before);
        assert!(
            state.last_error.is_none(),
            "an OAL failure must not raise the global banner"
        );
        assert!(
            state.auto_load_oal(),
            "a terminally failed one-shot read is re-armed for the next frame"
        );
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["OAL classes".to_owned()]
        );
    }

    #[test]
    fn custom_and_imported_snapshot_classes_never_request_teacher_details() {
        let mut state = live_state();
        state.enter_live("Live Student");
        let custom = custom_class("custom-1", "2026-11-25", "Cyber Ops");
        state.open_timetable_detail(custom);
        assert!(state.class_details.get("custom-1").is_none());

        // A saved/imported snapshot can carry a live-looking kind, but it is
        // not in the live schedule and must not call the server.
        state.saved_timetables = vec![SavedTimetable {
            id: "saved-1".to_owned(),
            owner: "Other Student".to_owned(),
            classes: vec![UiClass {
                key: "imported-1".to_owned(),
                kind: ClassKind::Ipl,
                ..custom_class("imported-1", "2026-11-25", "Cyber Ops")
            }],
            saved_at: "2026-11-25T00:00:00Z".to_owned(),
        }];
        let imported = state.saved_timetables[0].classes[0].clone();
        state.timetable_selected = None;
        state.open_timetable_detail(imported);
        assert!(state.class_details.get("imported-1").is_none());
        assert!(state.worker.take_typed_labels().is_empty());
    }

    #[test]
    fn failed_teacher_lookup_is_inline_cached_and_never_a_global_error() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.apply_typed(
            "Home schedule",
            TypedValue::UserSchedule(vec![live_schedule_class("class-1")]),
        );
        let class = state.view.classes[0].clone();
        state.open_timetable_detail(class);
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Class details".to_owned()]
        );
        let id = *state
            .pending
            .keys()
            .next()
            .expect("class details request is pending");

        state.worker.inject(Reply {
            id,
            label: "Class details".to_owned(),
            result: Err(LiveError {
                kind: crate::live::LiveErrorKind::Unverified,
                message: "no staff records".to_owned(),
            }),
        });
        state.drain_replies();

        assert_eq!(
            state.class_details.get("class-1"),
            Some(&ClassDetailsState::Unavailable)
        );
        assert!(state.last_error.is_none());
        assert!(
            state
                .log
                .iter()
                .any(|line| line.contains("Class details ERROR"))
        );

        // The failure is cached, so reopening never retries.
        state.timetable_selected = None;
        state.open_timetable_detail(state.view.classes[0].clone());
        assert!(state.worker.take_typed_labels().is_empty());
    }

    #[test]
    fn saved_timetables_persist_and_delete_removes_the_entry() {
        let dir = temp_data_dir("saved-delete");
        {
            let mut state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
            state.import_text = json!({
                "format": TIMETABLE_FORMAT,
                "version": TIMETABLE_VERSION,
                "owner": "Other Student",
                "classes": [custom_class("a", "2026-12-01", "Cyber Ops")],
            })
            .to_string();
            state.import_timetable_from_text().unwrap();
            assert_eq!(state.saved_timetables.len(), 1);
        }
        let mut reloaded = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        assert_eq!(reloaded.saved_timetables.len(), 1);
        let id = reloaded.saved_timetables[0].id.clone();
        assert_eq!(reloaded.saved_timetables[0].owner, "Other Student");
        reloaded.open_saved_view(&id);
        assert_eq!(reloaded.saved_view.as_deref(), Some(id.as_str()));
        reloaded.delete_saved_timetable(&id).unwrap();
        assert!(reloaded.saved_timetables.is_empty());
        assert!(reloaded.saved_view.is_none());

        let after = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        assert!(after.saved_timetables.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_imports_are_rejected_without_saving_anything() {
        let (mut state, dir) = timetable_state("import-invalid");
        for text in [
            "",
            "not json",
            "42",
            r#"{"format":"other.app","classes":[]}"#,
            r#"{"format":"npgo.timetable","version":2,"classes":[]}"#,
            r#"{"owner":"Other Student"}"#,
            r#"{"classes":[{"key":"only-a-key"}]}"#,
            r#"{"classes":[{"key":"a","date":"2026-12-01","subject":" ","location":"","start":"09:00","end":"10:00","kind":"Custom","seat":"","module_id":""}]}"#,
        ] {
            state.import_text = text.to_owned();
            assert!(
                state.import_timetable_from_text().is_err(),
                "must reject {text}"
            );
            assert!(
                state.saved_timetables.is_empty(),
                "nothing saved for {text}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn custom_classes_persist_and_only_own_custom_rows_are_deletable() {
        let dir = temp_data_dir("custom-persist");
        {
            let mut state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
            fill_add_form(&mut state, "Digital Forensics", Some(2));
            state.add_custom_class().unwrap();
            assert_eq!(state.status, "Class added.");
        }
        let mut reloaded = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        assert_eq!(reloaded.custom_classes.len(), 1);
        let key = reloaded.custom_classes[0].key.clone();
        assert!(reloaded.can_delete_custom(&key));
        assert!(reloaded.delete_custom_class(&key));
        assert!(reloaded.custom_classes.is_empty());

        reloaded.custom_classes = vec![custom_class("custom-1", "2026-12-01", "Cyber Ops")];
        reloaded.saved_timetables = vec![SavedTimetable {
            id: "saved-1".to_owned(),
            owner: "Other Student".to_owned(),
            classes: vec![custom_class("saved-class", "2026-12-01", "Cyber Ops")],
            saved_at: "2026-11-25T00:00:00Z".to_owned(),
        }];
        assert!(
            !reloaded.can_delete_custom("saved-class"),
            "saved people's rows are never deletable from the own board"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_default_off_and_persist_diagnostics_and_theme() {
        let dir = temp_data_dir("settings-persist");
        let mut state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        assert!(!state.settings.show_diagnostics, "diagnostics default off");
        assert_eq!(
            state.settings.webview_rendering,
            WebViewRendering::Auto,
            "sign-in rendering defaults to Auto"
        );
        assert!(
            state.settings.direct_saml_refresh,
            "direct SAML refresh defaults on"
        );
        assert!(
            state.show_barcode_home() && state.show_barcode_more(),
            "the barcode is shown in both places by default"
        );
        assert!(
            !state.qr_enhanced_detection(),
            "enhanced QR detection defaults off"
        );
        assert_eq!(state.splash_scale_percent(), 100);
        assert_eq!(state.color_theme(), "classic", "classic theme by default");
        state.set_show_diagnostics(true);
        state.set_theme(ThemeChoice::Dark);
        state.set_color_theme("forest", "Forest");
        state.set_webview_rendering(WebViewRendering::Software);
        state.set_direct_saml_refresh(false);
        state.set_show_barcode_home(false);
        state.set_splash_scale(72);
        state.set_splash_zoom(220);
        state.set_splash_pan(35, -45);
        state.set_show_splash_preview(true);
        state.set_qr_enhanced_detection(true);

        let reloaded = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        assert!(reloaded.settings.show_diagnostics);
        assert_eq!(
            reloaded.settings.webview_rendering,
            WebViewRendering::Software
        );
        assert!(
            !reloaded.settings.direct_saml_refresh,
            "an explicit off survives a reload"
        );
        assert_eq!(reloaded.settings.theme, ThemeChoice::Dark);
        assert_eq!(reloaded.color_theme(), "forest");
        assert!(!reloaded.show_barcode_home());
        assert!(reloaded.show_barcode_more());
        assert_eq!(reloaded.splash_scale_percent(), 72);
        assert!((reloaded.splash_scale() - 0.72).abs() < f32::EPSILON);
        assert_eq!(reloaded.splash_zoom_percent(), 220);
        assert!((reloaded.splash_zoom() - 2.2).abs() < f32::EPSILON);
        assert_eq!(reloaded.splash_pan_percent(), (35, -45));
        assert!((reloaded.splash_pan().0 - 0.35).abs() < f32::EPSILON);
        assert!((reloaded.splash_pan().1 + 0.45).abs() < f32::EPSILON);
        assert!(reloaded.show_splash_preview());
        assert!(
            reloaded.qr_enhanced_detection(),
            "the scanner choice survives a reload"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn splash_scale_is_clamped_to_its_range() {
        let (mut state, dir) = timetable_state("splash-scale-range");
        state.set_splash_scale(5);
        assert_eq!(state.splash_scale_percent(), SPLASH_SCALE_MIN);
        state.set_splash_scale(140);
        assert_eq!(state.splash_scale_percent(), 140);
        state.set_splash_scale(u8::MAX);
        assert_eq!(state.splash_scale_percent(), SPLASH_SCALE_MAX);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn splash_zoom_and_pan_are_clamped_to_their_ranges() {
        let (mut state, dir) = timetable_state("splash-zoom-range");
        assert_eq!(state.splash_zoom_percent(), SPLASH_ZOOM_MIN);
        assert_eq!(state.splash_pan_percent(), (0, 0));
        state.set_splash_zoom(1);
        assert_eq!(state.splash_zoom_percent(), SPLASH_ZOOM_MIN);
        state.set_splash_zoom(240);
        assert_eq!(state.splash_zoom_percent(), 240);
        state.set_splash_zoom(u8::MAX);
        assert_eq!(state.splash_zoom_percent(), SPLASH_ZOOM_MAX);
        state.set_splash_pan(-500, 500);
        assert_eq!(state.splash_pan_percent(), (-100, 100));
        state.set_splash_pan(20, -10);
        assert_eq!(state.splash_pan_percent(), (20, -10));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn back_dismisses_the_top_overlay_before_navigating() {
        let (mut state, dir) = timetable_state("back-order");
        state.navigate(Screen::Home);
        state.navigate(Screen::Modules);
        state.saved_timetables = vec![SavedTimetable {
            id: "saved-1".to_owned(),
            owner: "Other Student".to_owned(),
            classes: Vec::new(),
            saved_at: "2026-11-25T00:00:00Z".to_owned(),
        }];

        // Overlays are independent of the screen history: the first back press
        // only closes the top overlay.
        state.saved_list_open = true;
        state.saved_view = Some("saved-1".to_owned());
        assert!(state.handle_back());
        assert!(state.saved_view.is_none());
        assert!(state.saved_list_open);
        assert_eq!(state.screen, Screen::Modules);
        assert!(state.handle_back());
        assert!(!state.saved_list_open);
        assert_eq!(state.screen, Screen::Modules);

        // No overlay left: back pops one screen, then the root ignores it.
        state.open_add_modal();
        assert!(state.handle_back());
        assert!(!state.add_open);
        assert_eq!(state.screen, Screen::Modules);
        assert!(state.handle_back());
        assert_eq!(state.screen, Screen::Home);
        state.history.clear();
        assert!(!state.handle_back());
        assert_eq!(state.screen, Screen::Home);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_saved_timetable_is_ignored_with_a_notice() {
        let dir = temp_data_dir("timetable-corrupt-load");
        std::fs::write(dir.join("timetable.json"), "{ not json").unwrap();
        let state = AppState::new_with_worker(Some(dir.clone()), Worker::new_recording());
        assert!(state.custom_classes.is_empty());
        assert!(state.saved_timetables.is_empty());
        assert!(
            state
                .timetable_notice
                .as_deref()
                .is_some_and(|notice| notice.contains("Saved timetable could not be read")),
            "{:?}",
            state.timetable_notice
        );
        assert!(
            state
                .log
                .iter()
                .any(|line| line.contains("Saved timetable could not be read"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn barcode_identity_prefers_student_id_then_number() {
        assert_eq!(
            barcode_identity(" S1 ", "N1").as_deref(),
            Some("S1"),
            "the student id wins"
        );
        assert_eq!(
            barcode_identity("   ", " N1 ").as_deref(),
            Some("N1"),
            "the student number is the fallback"
        );
        assert_eq!(barcode_identity("", ""), None);
        assert!(barcode_owner_matches(Some("S1"), Some("S1")));
        assert!(!barcode_owner_matches(Some("S1"), Some("S2")));
        assert!(
            !barcode_owner_matches(None, Some("S1")),
            "an owner-less cache cannot be proven to match a known student"
        );
        assert!(
            barcode_owner_matches(Some("S1"), None),
            "without a comparable identity the cache is left alone"
        );
    }

    #[test]
    fn startup_restores_the_cached_barcode_and_its_owner() {
        let png = barcode_png([10, 20, 30, 255]);
        let (mut state, dir) = cached_barcode_state("barcode-startup", &png, "S1");

        assert!(state.barcode.is_some(), "the cache is kept for reuse");
        assert!(
            state.barcode().is_none(),
            "nothing is shown before a card reply proves the owner"
        );
        assert_eq!(
            state.barcode.as_ref().map(|b| b.png.as_slice()),
            Some(png.as_slice())
        );
        assert_eq!(
            state.barcode.as_ref().and_then(|b| b.owner.as_deref()),
            Some("S1")
        );
        assert_eq!(
            crate::storage::read_barcode(&state.storage.directory).as_deref(),
            Some(png.as_slice())
        );
        assert_eq!(
            crate::storage::read_barcode_owner(&state.storage.directory).as_deref(),
            Some("S1")
        );

        state.enter_live("Live Student");
        apply_card(&mut state, card_for("S1", "N1", "Live Student", None));
        let cached = state.barcode().expect("proven cached barcode");
        let again = state.barcode().expect("proven cached barcode");
        assert!(
            std::ptr::eq(cached, again),
            "barcode() returns a stable borrow, not a clone"
        );
        assert_eq!(cached.png, png);
        assert_eq!(cached.owner.as_deref(), Some("S1"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn barcode_stays_hidden_until_a_fresh_card_proves_the_new_identity() {
        let png = barcode_png([70, 80, 90, 255]);
        let (mut state, dir) = cached_barcode_state("barcode-proof", &png, "S1");
        state.enter_live("Next Student");

        assert!(
            state.barcode.is_some(),
            "the cache survives for same-student reuse"
        );
        assert!(
            state.barcode().is_none(),
            "a new live session hides the previous barcode"
        );
        assert!(state.ensure_card());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Card info".to_owned()]
        );

        // The new card reply has a name but no identity or barcode. An empty
        // identity must not count as a match for the old owner.
        apply_card(&mut state, card_for("", "", "Next Student", None));
        assert!(
            state.barcode().is_none(),
            "an empty identity must never expose the previous student's barcode"
        );
        assert!(
            state.barcode.is_some(),
            "the unproven cache is retained for a later proving reply"
        );

        // A reply that names the cached owner proves it and reuses the image.
        apply_card(&mut state, card_for("S1", "N1", "Live Student", None));
        assert!(state.barcode().is_some());
        assert_eq!(
            state.barcode().map(|barcode| barcode.png.as_slice()),
            Some(png.as_slice())
        );

        // A fresh barcode image from the new session is proof on its own.
        let new = barcode_png([0, 255, 0, 255]);
        state.enter_live("Live Student");
        assert!(state.barcode().is_none());
        apply_card(&mut state, card_for("", "", "Live Student", Some(&new)));
        assert_eq!(
            state.barcode().map(|barcode| barcode.png.as_slice()),
            Some(new.as_slice())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn same_student_keeps_the_cached_barcode_without_another_card_request() {
        let png = barcode_png([40, 50, 60, 255]);
        let (mut state, dir) = cached_barcode_state("barcode-same", &png, "S1");
        state.enter_live("Live Student");

        apply_card(&mut state, card_for("S1", "N1", "Live Student", None));

        assert!(state.barcode.is_some());
        assert_eq!(
            state.barcode.as_ref().map(|b| b.png.as_slice()),
            Some(png.as_slice())
        );
        assert_eq!(
            state.barcode.as_ref().and_then(|b| b.owner.as_deref()),
            Some("S1")
        );
        assert_eq!(
            crate::storage::read_barcode(&state.storage.directory).as_deref(),
            Some(png.as_slice())
        );
        assert_eq!(
            crate::storage::read_barcode_owner(&state.storage.directory).as_deref(),
            Some("S1")
        );
        assert!(!state.ensure_card());
        assert!(state.worker.take_typed_labels().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn different_student_replaces_the_barcode_and_persists_the_new_owner() {
        let old = barcode_png([255, 0, 0, 255]);
        let new = barcode_png([0, 0, 255, 255]);
        let (mut state, dir) = cached_barcode_state("barcode-different", &old, "S1");
        state.enter_live("Next Student");

        apply_card(&mut state, card_for("S2", "N2", "Next Student", Some(&new)));

        assert_ne!(old, new);
        assert!(state.barcode.is_some());
        assert_eq!(
            state.barcode.as_ref().map(|b| b.png.as_slice()),
            Some(new.as_slice())
        );
        assert_eq!(
            state.barcode.as_ref().and_then(|b| b.owner.as_deref()),
            Some("S2")
        );
        assert_eq!(
            crate::storage::read_barcode(&state.storage.directory).as_deref(),
            Some(new.as_slice())
        );
        assert_eq!(
            crate::storage::read_barcode_owner(&state.storage.directory).as_deref(),
            Some("S2")
        );
        assert!(!state.ensure_card());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn different_student_without_a_new_barcode_leaves_no_stale_image() {
        let old = barcode_png([255, 0, 0, 255]);
        let (mut state, dir) = cached_barcode_state("barcode-different-empty", &old, "S1");
        state.enter_live("Next Student");

        // A real session asks once; the reply maps a different identity with
        // no barcode and must not reuse the previous student's image.
        assert!(state.ensure_card());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Card info".to_owned()]
        );
        state.worker.inject(Reply {
            id: 1,
            label: "Card info".to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::CardInfo(
                card_for("S2", "N2", "Next Student", None),
            )))),
        });
        state.drain_replies();

        assert!(!state.barcode.is_some());
        assert!(state.barcode.is_none());
        assert!(
            state
                .barcode
                .as_ref()
                .and_then(|b| b.owner.as_deref())
                .is_none()
        );
        assert!(crate::storage::read_barcode(&state.storage.directory).is_none());
        assert!(crate::storage::read_barcode_owner(&state.storage.directory).is_none());
        // The one CardInfo attempt is not repeated for the same session.
        assert!(!state.ensure_card());
        assert!(state.worker.take_typed_labels().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn logout_clears_the_cached_barcode_its_owner_and_files() {
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
            .unwrap();
        let (mut state, dir) = timetable_state("barcode-logout");
        state.barcode = Some(apprewrite_api::Barcode {
            png: png.clone(),
            owner: Some("S9".to_owned()),
        });
        crate::storage::write_barcode(&state.storage.directory, &png);
        crate::storage::write_barcode_owner(&state.storage.directory, "S9");
        assert!(state.barcode.is_some());

        state.enter_live("Live Student");
        assert!(
            state.barcode.is_some(),
            "a normal session keeps the cached barcode"
        );
        assert_eq!(
            state.barcode.as_ref().and_then(|b| b.owner.as_deref()),
            Some("S9")
        );
        state.logout();

        assert!(!state.barcode.is_some());
        assert!(state.barcode.is_none());
        assert!(
            state
                .barcode
                .as_ref()
                .and_then(|b| b.owner.as_deref())
                .is_none()
        );
        assert!(crate::storage::read_barcode(&state.storage.directory).is_none());
        assert!(crate::storage::read_barcode_owner(&state.storage.directory).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
