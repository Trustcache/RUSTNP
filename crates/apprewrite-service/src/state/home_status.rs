//! Home attendance pills: the single owner of every class occurrence's colour.
//!
//! The Home hero and timeline both read [`AppState::home_mark`]. A result can
//! come from an in-app QR scan, from the server (class details and module
//! attendance lists, polled app-wide while signed in) or from the profile's
//! stored copy. Every source goes through [`StatusBoard`], which applies one
//! set of rules:
//!
//! - a mark belongs to one occurrence (key, date, start, end), never to a key
//!   alone, because a server key is shared by a module's lessons across weeks;
//! - a newer server answer replaces an older one, so an admin correction in
//!   either direction reaches Home. A reply to a request sent before the
//!   current mark was learned is stale and dropped;
//! - "unmarked" never erases a known result, because the server lags scans;
//! - an absence is only shown once the class has ended. Until then a server
//!   "absent" usually means attendance has not been submitted yet.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use chrono::{NaiveDate, Timelike};

use apprewrite_api::model::{
    AttendanceRowKind, BoardSlot, UiAttendanceClass, UiClass, attendance_row_kind, clock_minutes,
};
use apprewrite_core::model::{ClassDetails, ModuleAttendance};

use crate::live::TypedOp;
use crate::storage::AttendanceMarkRecord;

use super::{AppState, HOME_REFRESH_LABEL};

/// How long a result stays the Home hero's answer. After this the hero
/// advances to the normal next-up class; the timeline keeps the colour.
const HERO_MARK_WINDOW_SECS: i64 = 30 * 60;

/// Label prefix of the quiet per-module status reads. Failures are logged
/// only: a background poll must never raise the red error banner.
pub(super) const HOME_STATUS_LABEL_PREFIX: &str = "Home attendance status ";

/// Poll interval for a started class that is not confirmed present.
const POLL_OPEN: Duration = Duration::from_secs(5 * 60);
/// Poll interval for a present or ended class: admin corrections still land.
const POLL_SETTLED: Duration = Duration::from_secs(15 * 60);
/// Retry delay after a failed poll, instead of waiting a full interval.
const POLL_RETRY: Duration = Duration::from_secs(60);
/// Frame wake-up while today has classes, so polls run on an idle screen.
const POLL_WAKE: Duration = Duration::from_secs(60);

/// A known result for one occurrence and when it was learned (Unix seconds).
/// For a server answer that is when the request was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CheckInMark {
    kind: AttendanceRowKind,
    at: i64,
}

impl CheckInMark {
    /// Recent enough to drive the Home hero; tolerates small clock skew.
    fn is_recent(self, now: i64) -> bool {
        now.abs_diff(self.at) <= HERO_MARK_WINDOW_SECS as u64
    }
}

/// The local moment every display rule is evaluated against.
#[derive(Debug, Clone, Copy)]
struct Clock {
    today: NaiveDate,
    minutes: u32,
    unix: i64,
}

impl Clock {
    fn now() -> Self {
        let now = chrono::Local::now();
        Self {
            today: now.date_naive(),
            minutes: now.hour() * 60 + now.minute(),
            unix: now.timestamp(),
        }
    }

    fn started(self, class: &UiClass) -> bool {
        class.date < self.today
            || (class.date == self.today
                && clock_minutes(&class.start).is_some_and(|start| start <= self.minutes))
    }

    /// An unparseable end time keeps today's class running (neutral), so a
    /// malformed row can never turn red early.
    fn ended(self, class: &UiClass) -> bool {
        class.date < self.today
            || (class.date == self.today
                && clock_minutes(&class.end).is_some_and(|end| self.minutes >= end))
    }
}

fn unix_now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Debug, Default)]
pub(super) struct StatusBoard {
    marks: HashMap<BoardSlot, CheckInMark>,
    /// When each class key may be polled again.
    next_poll: HashMap<String, Instant>,
    /// Send time of each in-flight class-details request, by class key.
    class_requests: HashMap<String, i64>,
    /// Send time of each in-flight Home module-status request, by module.
    module_requests: HashMap<String, i64>,
}

impl StatusBoard {
    /// The result Home shows for this occurrence, if any.
    fn shown(&self, class: &UiClass, clock: Clock) -> Option<CheckInMark> {
        let mark = *self.marks.get(&class.board_slot())?;
        if mark.kind == AttendanceRowKind::Absent && !clock.ended(class) {
            return None;
        }
        Some(mark)
    }

    /// A result from an in-app scan was just learned, so it always wins.
    pub(super) fn record_scan(&mut self, slot: BoardSlot, kind: AttendanceRowKind) -> bool {
        if kind == AttendanceRowKind::Unmarked {
            return false;
        }
        self.marks.insert(
            slot,
            CheckInMark {
                kind,
                at: unix_now(),
            },
        );
        true
    }

    /// A server answer for one occurrence, as of when its request was sent.
    /// Returns whether the stored mark changed.
    fn observe(&mut self, slot: BoardSlot, kind: AttendanceRowKind, as_of: i64) -> bool {
        if kind == AttendanceRowKind::Unmarked {
            return false;
        }
        if let Some(mark) = self.marks.get(&slot)
            && (mark.at > as_of || mark.kind == kind)
        {
            return false;
        }
        self.marks.insert(slot, CheckInMark { kind, at: as_of });
        true
    }

    /// Merge the profile's stored marks; the newer record wins.
    fn merge_stored(&mut self, records: impl IntoIterator<Item = AttendanceMarkRecord>) {
        for record in records {
            let key = record.key.trim();
            let Ok(date) = NaiveDate::parse_from_str(record.date.trim(), "%Y-%m-%d") else {
                // Older files carry no occurrence; polling rebuilds today.
                continue;
            };
            if key.is_empty() {
                continue;
            }
            let slot = (key.to_owned(), date, record.start, record.end);
            self.observe(slot, record.kind, record.at);
        }
    }

    fn records(&self) -> Vec<AttendanceMarkRecord> {
        self.marks
            .iter()
            .map(|((key, date, start, end), mark)| AttendanceMarkRecord {
                key: key.clone(),
                date: date.format("%Y-%m-%d").to_string(),
                start: start.clone(),
                end: end.clone(),
                kind: mark.kind,
                at: mark.at,
            })
            .collect()
    }

    fn poll_due(&self, key: &str, now: Instant) -> bool {
        self.next_poll.get(key).is_none_or(|due| now >= *due)
    }

    /// Make every class due again (manual refresh, app resume).
    pub(super) fn reset_polls(&mut self) {
        self.next_poll.clear();
    }

    /// Remember when a class-details request left, so its reply can be
    /// ordered against marks learned meanwhile.
    pub(super) fn class_request_sent(&mut self, key: &str) {
        self.class_requests.insert(key.to_owned(), unix_now());
    }

    /// A class-details request failed: forget it and retry soon.
    pub(super) fn class_request_failed(&mut self, key: &str) {
        if self.class_requests.remove(key).is_some() && self.next_poll.contains_key(key) {
            self.next_poll
                .insert(key.to_owned(), Instant::now() + POLL_RETRY);
        }
    }

    /// A Home module-status request failed; the next poll may ask again.
    pub(super) fn module_request_failed(&mut self, label: &str) {
        if let Some(module_id) = label.strip_prefix(HOME_STATUS_LABEL_PREFIX) {
            self.module_requests.remove(module_id);
        }
    }
}

impl AppState {
    /// The colour of a Home timeline row.
    pub fn home_mark(&self, class: &UiClass) -> Option<AttendanceRowKind> {
        self.home_status
            .shown(class, Clock::now())
            .map(|mark| mark.kind)
    }

    /// The colour of the Home hero: the same result, only while it is recent.
    pub fn home_hero_mark(&self, class: &UiClass) -> Option<AttendanceRowKind> {
        let clock = Clock::now();
        self.home_status
            .shown(class, clock)
            .filter(|mark| mark.is_recent(clock.unix))
            .map(|mark| mark.kind)
    }

    /// Merge the profile's stored marks. Called when a profile is loaded, so a
    /// session rebuild or process restart keeps results the server lags on.
    pub(super) fn load_home_marks(&mut self) {
        let records = crate::storage::read_attendance_marks(&self.profile_dir);
        self.home_status.merge_stored(records);
    }

    /// Store an in-app scan result for its occurrence.
    pub(super) fn record_scan_mark(&mut self, slot: BoardSlot, kind: AttendanceRowKind) {
        if self.home_status.record_scan(slot, kind) {
            self.persist_home_marks();
        }
    }

    /// Per-frame, app-wide poll of today's started classes. Each class is
    /// re-read every few minutes (less often once present or ended) from class
    /// details, and its module's attendance list is read alongside, because
    /// that list can report an admin correction before class details does.
    pub fn poll_home_status(&mut self) {
        if !self.home_status_ready() || self.request_pending(HOME_REFRESH_LABEL) {
            return;
        }
        let clock = Clock::now();
        let now = Instant::now();
        let due: Vec<(String, String, Duration)> = self
            .view
            .classes
            .iter()
            .filter(|class| class.date == clock.today && clock.started(class))
            .filter(|class| !class.key.trim().is_empty())
            .filter(|class| self.home_status.poll_due(&class.key, now))
            .map(|class| {
                let present = self
                    .home_status
                    .shown(class, clock)
                    .is_some_and(|mark| mark.kind == AttendanceRowKind::Attended);
                let interval = if present || clock.ended(class) {
                    POLL_SETTLED
                } else {
                    POLL_OPEN
                };
                (class.key.clone(), class.module_id.clone(), interval)
            })
            .collect();
        let mut modules = BTreeSet::new();
        for (key, module_id, interval) in due {
            self.home_status
                .next_poll
                .insert(key.clone(), now + interval);
            self.request_class_status(key);
            if !module_id.trim().is_empty() {
                modules.insert(module_id);
            }
        }
        for module_id in modules {
            self.request_home_module_status(module_id);
        }
    }

    /// Re-read every started class now instead of on its interval.
    pub fn refresh_home_status(&mut self) {
        self.home_status.reset_polls();
        self.poll_home_status();
    }

    /// Wake-up delay for an idle screen while today still has classes.
    pub fn home_status_repaint_after(&self) -> Option<Duration> {
        let today = chrono::Local::now().date_naive();
        (self.home_status_ready() && self.view.classes.iter().any(|class| class.date == today))
            .then_some(POLL_WAKE)
    }

    /// Statuses may only be read and stored for the profile the session is
    /// proven to belong to, matching the persistence rule.
    fn home_status_ready(&self) -> bool {
        if !self.session.logged_in || !self.session.live_enabled || !self.is_live() {
            return false;
        }
        if self.sso.pending || self.auto_login.restoring || self.auto_login.refreshing {
            return false;
        }
        self.accounts
            .active
            .as_deref()
            .is_none_or(|active| self.session_bound_key.as_deref() == Some(active))
    }

    /// Dispatched directly, like the health ping, so a background read never
    /// changes the status line.
    fn request_home_module_status(&mut self, module_id: String) {
        if self.home_status.module_requests.contains_key(&module_id) {
            return;
        }
        self.home_status
            .module_requests
            .insert(module_id.clone(), unix_now());
        let label = format!("{HOME_STATUS_LABEL_PREFIX}{module_id}");
        self.log.push(format!("→ {label} [typed core call]"));
        let id = self
            .worker
            .typed(TypedOp::HomeModuleStatus { module_id }, &label);
        self.track_call(id, &label);
    }

    /// The student's own status from a class-details reply.
    pub(super) fn note_class_status(&mut self, class_key: &str, details: &ClassDetails) {
        let as_of = self
            .home_status
            .class_requests
            .remove(class_key)
            .unwrap_or_else(unix_now);
        let kind = attendance_row_kind(
            details.attendance_status_id,
            &details.attendance_status_label,
        );
        let today = chrono::Local::now().date_naive();
        let slots: Vec<BoardSlot> = self
            .view
            .classes
            .iter()
            .filter(|class| class.date == today && class.key == class_key.trim())
            .map(UiClass::board_slot)
            .collect();
        self.observe_all(slots.into_iter().map(|slot| (slot, kind)), as_of);
    }

    /// Statuses from a module attendance list (Modules screen or Home poll).
    /// A row only describes the occurrence on its own date.
    pub(super) fn note_module_attendance(
        &mut self,
        module_id: &str,
        rows: &[UiAttendanceClass],
        as_of: i64,
    ) {
        let updates: Vec<(BoardSlot, AttendanceRowKind)> = rows
            .iter()
            .flat_map(|row| {
                let kind = attendance_row_kind(row.status_id, &row.status);
                self.view
                    .classes
                    .iter()
                    .filter(move |class| {
                        class.date == row.date
                            && (class.key == row.key
                                || (class.module_id == module_id && class.start == row.start))
                    })
                    .map(move |class| (class.board_slot(), kind))
            })
            .collect();
        self.observe_all(updates, as_of);
    }

    /// The module-attendance list arrived for the Modules screen.
    pub(super) fn note_module_view(&mut self, module_id: &str, rows: &[UiAttendanceClass]) {
        self.note_module_attendance(module_id, rows, unix_now());
    }

    /// A Home-only module reply, mapped into a scratch view so the Modules
    /// screen keeps whatever module it shows.
    pub(super) fn apply_home_module_status(
        &mut self,
        module_id: &str,
        attendance: &ModuleAttendance,
    ) {
        let as_of = self
            .home_status
            .module_requests
            .remove(module_id)
            .unwrap_or_else(unix_now);
        let mut scratch = apprewrite_api::view::ViewData::default();
        apprewrite_api::view::map_module_attendance(module_id, attendance, &mut scratch);
        self.note_module_attendance(module_id, &scratch.attendance_classes, as_of);
    }

    fn observe_all(
        &mut self,
        updates: impl IntoIterator<Item = (BoardSlot, AttendanceRowKind)>,
        as_of: i64,
    ) {
        let mut changed = false;
        for (slot, kind) in updates {
            changed |= self.home_status.observe(slot, kind, as_of);
        }
        if changed {
            self.persist_home_marks();
        }
    }

    /// Write the marks to the active profile. Nothing is written until the
    /// session is bound to that account, so a refresh that signs in another
    /// student can never copy the previous student's marks over.
    pub(super) fn persist_home_marks(&mut self) {
        if self.profile_dir.is_empty() || self.profile_dir == "<unavailable>" {
            return;
        }
        if let Some(active) = self.accounts.active.as_deref()
            && self.session_bound_key.as_deref() != Some(active)
        {
            return;
        }
        let records = self.home_status.records();
        if let Err(err) = crate::storage::write_attendance_marks(&self.profile_dir, &records) {
            self.log
                .push(format!("Check-in marks could not be saved: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{LiveError, LiveErrorKind, Reply, ReplyPayload, TypedValue, Worker};
    use apprewrite_api::model::ClassKind;
    use apprewrite_core::model::{
        ATTENDANCE_ABSENT, ATTENDANCE_PRESENT, ATTENDANCE_UNMARKED, ClassAttendance,
        ClassAttendanceList,
    };

    use AttendanceRowKind::{Absent, Attended};

    fn today() -> NaiveDate {
        chrono::Local::now().date_naive()
    }

    fn class_on(key: &str, date: NaiveDate, start: &str, end: &str) -> UiClass {
        UiClass {
            key: key.to_owned(),
            date,
            subject: "CYBER OPS".to_owned(),
            location: String::new(),
            start: start.to_owned(),
            end: end.to_owned(),
            kind: ClassKind::Ipl,
            seat: String::new(),
            module_id: "m1".to_owned(),
            repeat_weekly: true,
        }
    }

    /// Runs all day, so it has started and not ended whenever tests run.
    fn running(key: &str) -> UiClass {
        class_on(key, today(), "00:00", "23:59")
    }

    fn clock_at(date: NaiveDate, minutes: u32, unix: i64) -> Clock {
        Clock {
            today: date,
            minutes,
            unix,
        }
    }

    fn live_state() -> AppState {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-home-status-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = AppState::new_with_worker(Some(dir), Worker::new_recording());
        state.enter_live("Live Student");
        // Settle the session-entry dashboard load so only polls remain.
        state.pending.clear();
        let _ = state.worker.take_typed_labels();
        state
    }

    fn details(status_id: i64, label: &str) -> ClassDetails {
        ClassDetails {
            attendance_status_id: status_id,
            attendance_status_label: label.to_owned(),
            ..Default::default()
        }
    }

    fn module_row(key: &str, date: NaiveDate, status_id: i64, label: &str) -> ModuleAttendance {
        let start = date
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .to_utc()
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        ModuleAttendance {
            list: ClassAttendanceList {
                list: vec![ClassAttendance {
                    primary_key: key.to_owned(),
                    start_date_time: start,
                    status_attendance_id: status_id,
                    status_attendance_label: label.to_owned(),
                    ..Default::default()
                }],
            },
            ..Default::default()
        }
    }

    fn pending_id(state: &AppState, label: &str) -> u64 {
        state
            .pending
            .iter()
            .find(|(_, call)| call.label == label)
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("no pending call labelled {label}"))
    }

    fn reply(state: &mut AppState, label: &str, result: Result<ReplyPayload, LiveError>) {
        let id = pending_id(state, label);
        state.worker.inject(Reply {
            id,
            label: label.to_owned(),
            result,
        });
        state.drain_replies();
    }

    fn offline() -> Result<ReplyPayload, LiveError> {
        Err(LiveError {
            kind: LiveErrorKind::Network,
            message: "offline".to_owned(),
        })
    }

    #[test]
    fn an_absence_only_shows_once_its_occurrence_has_ended() {
        let date = today();
        let class = class_on("c1", date, "09:00", "10:00");
        let mut board = StatusBoard::default();
        assert!(board.observe(class.board_slot(), Absent, 100));

        assert_eq!(board.shown(&class, clock_at(date, 9 * 60 + 30, 200)), None);
        let after = board.shown(&class, clock_at(date, 10 * 60, 200));
        assert_eq!(after.map(|mark| mark.kind), Some(Absent));

        // Next week's lesson shares the key but is a different occurrence.
        let next_week = class_on("c1", date + chrono::Days::new(7), "09:00", "10:00");
        let later = clock_at(next_week.date, 11 * 60, 300);
        assert_eq!(board.shown(&next_week, later), None);
    }

    #[test]
    fn an_unparseable_end_time_never_turns_red() {
        let date = today();
        let class = class_on("c1", date, "09:00", "");
        let mut board = StatusBoard::default();
        board.observe(class.board_slot(), Absent, 100);
        assert_eq!(board.shown(&class, clock_at(date, 23 * 60, 200)), None);
    }

    #[test]
    fn newer_server_answers_win_in_both_directions() {
        let slot = running("c1").board_slot();
        let mut board = StatusBoard::default();
        assert!(board.observe(slot.clone(), Attended, 100));
        // An admin correction learned later replaces the colour...
        assert!(board.observe(slot.clone(), Absent, 200));
        assert_eq!(board.marks[&slot].kind, Absent);
        // ...and so does a correction back.
        assert!(board.observe(slot.clone(), Attended, 300));
        assert_eq!(board.marks[&slot].kind, Attended);
        // A reply to a request sent before the current mark is stale.
        assert!(!board.observe(slot.clone(), Absent, 250));
        assert_eq!(board.marks[&slot].kind, Attended);
        // "Unmarked" never erases a known result.
        assert!(!board.observe(slot.clone(), AttendanceRowKind::Unmarked, 400));
        assert_eq!(board.marks[&slot].kind, Attended);
    }

    #[test]
    fn a_stale_poll_reply_cannot_override_a_fresh_scan() {
        let mut state = live_state();
        let class = running("c1");
        state.view.classes = vec![class.clone()];
        // The poll left before the scan; it still reports "absent".
        state.home_status.class_requests.insert("c1".to_owned(), 0);
        state.record_scan_mark(class.board_slot(), Attended);
        state.note_class_status("c1", &details(ATTENDANCE_ABSENT, "Absent"));
        assert_eq!(state.home_mark(&class), Some(Attended));
        assert_eq!(state.home_hero_mark(&class), Some(Attended));
    }

    #[test]
    fn marks_persist_per_profile_and_the_hero_window_expires() {
        let mut state = live_state();
        let class = running("c1");
        state.view.classes = vec![class.clone()];
        state.note_class_status("c1", &details(ATTENDANCE_PRESENT, "Present"));
        assert_eq!(state.home_hero_mark(&class), Some(Attended));

        let dir = state.profile_dir.clone();
        let stored = crate::storage::read_attendance_marks(&dir);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].kind, Attended);

        // A reload merges the stored copy; an old mark colours the row only.
        state.home_status = StatusBoard::default();
        let mut old = stored[0].clone();
        old.at -= HERO_MARK_WINDOW_SECS + 60;
        crate::storage::write_attendance_marks(&dir, &[old]).unwrap();
        state.load_home_marks();
        assert_eq!(state.home_mark(&class), Some(Attended));
        assert_eq!(state.home_hero_mark(&class), None);

        state.logout();
        assert_eq!(state.home_mark(&class), None);
        assert!(crate::storage::read_attendance_marks(&dir).is_empty());
    }

    #[test]
    fn module_rows_match_only_their_own_date() {
        let mut state = live_state();
        let class = running("c1");
        state.view.classes = vec![class.clone()];

        // Same key a week earlier: a past lesson, not today's.
        let last_week = today() - chrono::Days::new(7);
        let old = module_row("c1", last_week, ATTENDANCE_ABSENT, "Absent");
        state.apply_typed(
            "Home attendance status m1",
            TypedValue::HomeModuleStatus("m1".to_owned(), old),
        );
        assert!(state.home_status.marks.is_empty());

        // Today's row matches by module and start even under another key.
        let row = module_row("row-9", today(), ATTENDANCE_PRESENT, "Present");
        state.apply_typed(
            "Module attendance",
            TypedValue::ModuleAttendance("m1".to_owned(), row),
        );
        assert_eq!(state.home_mark(&class), Some(Attended));
    }

    #[test]
    fn polls_ask_once_per_interval_and_a_refresh_asks_again() {
        let mut state = live_state();
        state.view.classes = vec![running("c1"), running("c1"), running("c2")];
        let mut later = running("c3");
        later.start = "23:59".to_owned();
        state.view.classes.push(later);

        state.poll_home_status();
        let labels = state.worker.take_typed_labels();
        assert_eq!(
            labels,
            vec![
                "Class details",
                "Class details",
                "Home attendance status m1"
            ]
        );
        // Answered (here: failed) calls free the slots; the next interval
        // has not come yet.
        reply(&mut state, "Class details", offline());
        reply(&mut state, "Class details", offline());
        reply(&mut state, "Home attendance status m1", offline());
        state.poll_home_status();
        assert!(state.worker.take_typed_labels().is_empty());

        state.refresh_home_status();
        assert_eq!(state.worker.take_typed_labels().len(), 3);
        assert!(state.home_status_repaint_after().is_some());
    }

    #[test]
    fn polls_wait_for_the_dashboard_refresh() {
        let mut state = live_state();
        state.view.classes = vec![running("c1")];
        state.typed_request(TypedOp::HomeRefresh, HOME_REFRESH_LABEL);
        let _ = state.worker.take_typed_labels();
        state.poll_home_status();
        assert!(state.worker.take_typed_labels().is_empty());
    }

    #[test]
    fn cached_teacher_details_do_not_block_status_polls() {
        let mut state = live_state();
        state.view.classes = vec![running("c1")];
        state.class_details.begin("c1");
        state.class_details.finish("c1", Vec::new());
        state.poll_home_status();
        assert!(
            state
                .worker
                .take_typed_labels()
                .contains(&"Class details".to_owned())
        );
    }

    #[test]
    fn failed_polls_are_quiet_and_retry_sooner() {
        let mut state = live_state();
        state.view.classes = vec![running("c1")];
        state.status = "Ready".to_owned();
        state.poll_home_status();
        let _ = state.worker.take_typed_labels();

        reply(&mut state, "Home attendance status m1", offline());
        reply(&mut state, "Class details", offline());
        assert!(state.last_error.is_none());
        assert_eq!(state.status, "Ready");
        assert!(state.home_status.module_requests.is_empty());
        let retry = state.home_status.next_poll["c1"];
        assert!(retry <= Instant::now() + POLL_RETRY);
    }

    #[test]
    fn a_successful_poll_updates_the_pill_without_touching_the_status_line() {
        let mut state = live_state();
        let class = running("c1");
        state.view.classes = vec![class.clone()];
        state.status = "Ready".to_owned();
        state.poll_home_status();
        let _ = state.worker.take_typed_labels();

        let row = module_row("c1", today(), ATTENDANCE_UNMARKED, "Unmarked");
        let value = TypedValue::HomeModuleStatus("m1".to_owned(), row);
        reply(
            &mut state,
            "Home attendance status m1",
            Ok(ReplyPayload::Typed(Box::new(value))),
        );
        let value = TypedValue::ClassDetails {
            key: "c1".to_owned(),
            details: details(ATTENDANCE_PRESENT, "Present"),
        };
        reply(
            &mut state,
            "Class details",
            Ok(ReplyPayload::Typed(Box::new(value))),
        );
        assert_eq!(state.status, "Ready");
        assert_eq!(state.home_mark(&class), Some(Attended));
        assert!(state.view.attendance_classes.is_empty());
    }
}
