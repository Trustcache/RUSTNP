//! Attendance check-in state and QR scan orchestration.
//!
//! `AppState` remains the screen-facing facade, while this module owns the
//! scanned-token queue, attendance reply transitions and late-remark actions.
//! The Home colours a scan produces are handed to `home_status`.

use std::time::{Duration, Instant};

use apprewrite_api::model::{AttendanceRowKind, BoardSlot, attendance_row_kind};
use apprewrite_core::model::{AttendanceInfoOutput, ClassDetails, ModuleAttendance};

use crate::live::{LiveError, TypedOp};

use super::{AppState, Screen};

/// Friendly mapping for the attendance endpoint's expired-token server error.
pub const QR_TOKEN_EXPIRED: &str =
    "This QR code has expired or is no longer valid. Scan the current code.";

#[derive(Debug, Default)]
pub struct AttendanceState {
    pub summary: Option<apprewrite_api::model::AttendanceSummary>,
    /// True from an accepted scan until the summary reply (or its error).
    pub loading: bool,
    /// Scan-level message (empty state / rejected token), never the token.
    pub message: String,
    pub remark_open: bool,
    pub remark_draft: String,
    /// Local wall-clock time (`HH:MM`) the current summary was recorded.
    pub recorded_at: String,
    /// Class key for the summary currently in flight.
    pending_class_key: String,
    /// Occurrence the in-flight scan belongs to, resolved while the reply is
    /// still accompanied by the schedule row it names.
    pending_slot: Option<BoardSlot>,
    fallback_attendance_id: String,
    fallback_status: String,
}

/// A scanned attendance token waiting for the live session to become ready.
/// The token stays in memory only and is never rendered or logged.
pub(super) struct PendingScan {
    token: String,
    queued_at: Instant,
}

/// Do not hold a scanned QR indefinitely when sign-in never completes.
const PENDING_SCAN_TIMEOUT: Duration = Duration::from_secs(120);

/// The QR token endpoint reports an unusable token as `token is not valid`.
/// Only the attendance-info call is mapped: transient network failures and
/// other endpoints keep their original wording, and nothing is retried.
fn is_expired_qr_token(label: &str, message: &str) -> bool {
    label == "Attendance info" && message.to_ascii_lowercase().contains("token is not valid")
}

impl AttendanceState {
    /// Clear the scan in progress. Home colours live in `home_status`.
    pub(super) fn reset_scan(&mut self) {
        *self = Self::default();
    }

    fn begin_scan(
        &mut self,
        class_key: String,
        slot: Option<BoardSlot>,
        fallback_id: String,
        fallback_status: String,
    ) {
        self.summary = None;
        self.loading = true;
        self.message.clear();
        self.remark_open = false;
        self.remark_draft.clear();
        self.pending_class_key = class_key;
        self.pending_slot = slot;
        self.fallback_attendance_id = fallback_id;
        self.fallback_status = fallback_status;
    }

    /// Show the summary and return the occurrence and result it settles.
    fn apply_summary(
        &mut self,
        summary: apprewrite_api::model::AttendanceSummary,
    ) -> Option<(BoardSlot, AttendanceRowKind)> {
        let kind = attendance_row_kind(summary.status_id, &summary.status);
        let marked = self.pending_slot.take().map(|slot| (slot, kind));
        self.summary = Some(summary);
        self.recorded_at = chrono::Local::now().format("%H:%M").to_string();
        self.loading = false;
        self.message.clear();
        self.remark_draft = self
            .summary
            .as_ref()
            .map(|summary| summary.student_remark.clone())
            .unwrap_or_default();
        self.pending_class_key.clear();
        self.fallback_attendance_id.clear();
        self.fallback_status.clear();
        marked
    }

    fn fail_request(&mut self) {
        self.loading = false;
        self.pending_class_key.clear();
        self.pending_slot = None;
        self.fallback_attendance_id.clear();
        self.fallback_status.clear();
    }
}

impl AppState {
    fn auth_ready_for_scan(&self) -> bool {
        self.session.logged_in
            && self.is_live()
            && !self.sso.pending
            && !self.auto_login.restoring
            && !self.auto_login.refreshing
    }

    /// True while a scanned token is waiting for sign-in/session restoration.
    pub fn waiting_for_scan(&self) -> bool {
        self.pending_scan.is_some()
    }

    /// Accept a scanned attendance token. If the live client is not ready yet,
    /// queue it and let the frame loop flush it once auth is ready instead of
    /// sending a request with an empty/partial session.
    fn submit_attendance_scan(&mut self, token: String) {
        self.navigate(Screen::Attendance);
        self.attendance.reset_scan();
        self.pending_scan = Some(PendingScan {
            token,
            queued_at: Instant::now(),
        });
        self.poll_pending_scan();
    }

    /// Consume and validate the native scanner's take-once result.
    pub fn poll_attendance_scan(&mut self) {
        if let Some(reason) = apprewrite_platform::take_scan_closed() {
            match reason {
                Some(err) => {
                    self.view.notice(err.clone());
                    self.status = err;
                }
                None => {
                    if self.status == "Opening the QR scanner…" {
                        self.status.clear();
                    }
                }
            }
        }
        let Some(text) = apprewrite_platform::scan::take_scan_result() else {
            return;
        };
        match apprewrite_platform::scan::parse_attendance_qr(&text) {
            Ok(token) => self.submit_attendance_scan(token),
            Err(err) => {
                self.view.notice(err.message());
                self.status = err.message().to_owned();
            }
        }
    }

    pub fn start_attendance_scan(&mut self) {
        let options = apprewrite_platform::scan::ScanOptions {
            enhanced_detection: self.settings.qr_enhanced_detection,
            speedup_cam: self.settings.experimental_speedup_cam,
            decode_speedup: self.settings.experimental_camera_decode_speedup,
        };
        match apprewrite_platform::scan::start_scan(options) {
            Ok(()) => self.status = "Opening the QR scanner…".to_owned(),
            Err(err) => self.view.notice(err),
        }
    }

    /// Runs every frame. Sends a queued attendance request only after the live
    /// session and any sign-in/refresh round-trip have settled.
    pub fn poll_pending_scan(&mut self) {
        let Some(pending) = self.pending_scan.as_ref() else {
            return;
        };
        if !self.auth_ready_for_scan() {
            if pending.queued_at.elapsed() >= PENDING_SCAN_TIMEOUT {
                self.pending_scan = None;
                self.attendance.loading = false;
                self.attendance.message =
                    "The session did not finish loading. Scan the QR again.".to_owned();
                self.status = self.attendance.message.clone();
            } else {
                self.attendance.loading = false;
                self.attendance.message = "Waiting for the session to finish loading…".to_owned();
                self.status = self.attendance.message.clone();
            }
            return;
        }
        let Some(pending) = self.pending_scan.take() else {
            return;
        };
        self.attendance.reset_scan();
        self.attendance.loading = true;
        // Kept until the reply names the class.
        self.linked.remember_scan(&pending.token);
        if !self.typed_request(
            TypedOp::AttendanceInfo {
                token: pending.token,
                redirect: 3,
            },
            "Attendance info",
        ) {
            self.linked.forget_scan();
            self.attendance.loading = false;
            self.attendance.message =
                "Attendance check-in could not start. Scan the QR again.".to_owned();
        }
    }

    pub(super) fn apply_attendance_info(&mut self, info: Option<AttendanceInfoOutput>) {
        self.attendance.loading = false;
        let Some(info) = info else {
            self.linked.forget_scan();
            self.attendance.summary = None;
            self.attendance.message =
                "The attendance response did not include any details.".to_owned();
            return;
        };
        // The reply names the class even when this student is not registered
        // for it.
        match info.attendance_structure.as_ref() {
            Some(structure) => {
                let class = structure.class_info.clone();
                self.start_linked_check_ins(&class);
            }
            None => self.linked.forget_scan(),
        }
        if info.is_student_not_registered {
            self.attendance.summary = None;
            self.attendance.message = "Not registered for this class.".to_owned();
            return;
        }
        let Some(structure) = info.attendance_structure else {
            self.attendance.summary = None;
            self.attendance.message =
                "The attendance status for this QR code was not recognised.".to_owned();
            return;
        };
        let class_key = structure.class_info.primary_key.trim().to_owned();
        if class_key.is_empty() {
            self.attendance.summary = None;
            self.attendance.message =
                "The attendance response did not include a class key.".to_owned();
            return;
        }
        let today = chrono::Local::now().date_naive();
        let slot = self
            .view
            .classes
            .iter()
            .find(|class| class.date == today && class.key == class_key)
            .map(|class| class.board_slot());
        self.attendance.begin_scan(
            class_key.clone(),
            slot,
            structure.attendance_info.attendance_primary_key.clone(),
            structure.attendance_info.attendance_status_label.clone(),
        );
        self.typed_request(
            TypedOp::AttendanceSummary { class_key },
            "Attendance summary",
        );
    }

    pub(super) fn apply_attendance_summary(
        &mut self,
        class_key: String,
        details: ClassDetails,
        attendance: ModuleAttendance,
    ) {
        if self.attendance.pending_class_key != class_key {
            self.log
                .push("Attendance summary: ignored a reply for a superseded scan.".to_owned());
            return;
        }
        let summary = apprewrite_api::view::map_attendance_summary(
            &details,
            &attendance,
            &self.attendance.fallback_attendance_id,
            &self.attendance.fallback_status,
        );
        if let Some((slot, kind)) = self.attendance.apply_summary(summary) {
            self.record_scan_mark(slot, kind);
        }
    }

    pub(super) fn apply_attendance_remark_saved(&mut self, id: String, remarks: String) {
        if let Some(summary) = self.attendance.summary.as_mut()
            && summary.student_attendance_id == id
        {
            summary.student_remark = remarks.clone();
        }
        self.attendance.remark_open = false;
        self.attendance.remark_draft = remarks;
        self.status = "Attendance remark saved.".to_owned();
    }

    /// Clear attendance request state for either check-in call. Returns true
    /// only when the expired-token condition was fully handled; other failures
    /// continue through the app's ordinary error mapping.
    pub(super) fn handle_attendance_error(&mut self, label: &str, err: &LiveError) -> bool {
        if label != "Attendance info" && label != "Attendance summary" {
            return false;
        }
        if label == "Attendance info" {
            self.linked.forget_scan();
        }
        self.attendance.fail_request();
        // Expired QR tokens are a normal user condition, not a transport
        // failure: drop the stale summary and show the actionable scan hint.
        // Nothing retries the same token.
        if !is_expired_qr_token(label, &err.message) {
            return false;
        }
        self.attendance.summary = None;
        self.attendance.loading = false;
        self.attendance.message = QR_TOKEN_EXPIRED.to_owned();
        self.status = QR_TOKEN_EXPIRED.to_owned();
        self.log.push(format!(
            "← {label} ERROR [{}] token rejected; cleared the stale attendance scan",
            err.kind.label()
        ));
        self.last_error = None;
        true
    }

    /// Whether an accepted scan is still waiting for its summary reply.
    pub fn attendance_loading(&self) -> bool {
        self.attendance.loading
    }

    pub fn attendance_summary(&self) -> Option<&apprewrite_api::model::AttendanceSummary> {
        self.attendance.summary.as_ref()
    }

    /// Local `HH:MM` the shown summary was recorded, empty when none.
    pub fn attendance_recorded_at(&self) -> &str {
        &self.attendance.recorded_at
    }

    /// Scan-level message (empty state or rejected token).
    pub fn attendance_message(&self) -> &str {
        &self.attendance.message
    }

    /// Dismiss the check-in result, returning the screen to its idle state.
    /// The class's check-in mark is kept for Home.
    pub fn dismiss_attendance_summary(&mut self) {
        if self.attendance.loading || self.pending_scan.is_some() {
            return;
        }
        self.attendance.reset_scan();
    }

    pub fn attendance_remark_open(&self) -> bool {
        self.attendance.remark_open
    }

    pub fn attendance_remark_draft_mut(&mut self) -> &mut String {
        &mut self.attendance.remark_draft
    }

    /// Open the late-remark editor with the saved remark, if any. Only an exact
    /// `late` status offers this action.
    pub fn open_attendance_remark(&mut self) -> bool {
        let Some(summary) = self.attendance.summary.as_ref() else {
            return false;
        };
        if !summary.is_late() {
            return false;
        }
        self.attendance.remark_draft = summary.student_remark.clone();
        self.attendance.remark_open = true;
        true
    }

    pub fn close_attendance_remark(&mut self) {
        self.attendance.remark_open = false;
    }

    /// Send the remark against the real `StudentAttendanceId` selected by the
    /// summary, never the scanned QR token.
    pub fn submit_attendance_remark(&mut self) -> bool {
        let Some(summary) = self.attendance.summary.as_ref() else {
            return false;
        };
        if !summary.is_late() {
            return false;
        }
        let id = summary.student_attendance_id.trim().to_owned();
        if id.is_empty() {
            self.last_error = Some(crate::live::LiveError {
                kind: crate::live::LiveErrorKind::Unverified,
                message: "Attendance remark id is unavailable for this class.".to_owned(),
            });
            return false;
        }
        let remarks = self.attendance.remark_draft.trim().to_owned();
        self.typed_request(
            TypedOp::UpdateAttendanceRemarks { id, remarks },
            "Attendance remark",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{TypedValue, Worker};
    use apprewrite_api::model::UiClass;

    fn marked_class(key: &str) -> UiClass {
        UiClass {
            key: key.to_owned(),
            date: chrono::Local::now().date_naive(),
            subject: "Live class".to_owned(),
            location: String::new(),
            start: "09:00".to_owned(),
            end: "10:00".to_owned(),
            kind: apprewrite_api::model::ClassKind::Ipl,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: false,
        }
    }

    fn kind(state: &AppState, key: &str) -> Option<AttendanceRowKind> {
        state.home_mark(&marked_class(key))
    }

    fn live_state() -> AppState {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-attendance-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        AppState::new_with_worker(Some(dir), Worker::new_recording())
    }

    #[test]
    fn expired_qr_token_is_actionable_and_never_retried() {
        let mut state = live_state();
        state.enter_live("Live Student");
        state.attendance.loading = true;
        state.attendance.message = "Old attendance status".to_owned();
        state.handle_error(
            "Attendance info",
            LiveError {
                kind: crate::live::LiveErrorKind::Server,
                message: "Server error: ToKeN iS NoT VaLiD".to_owned(),
            },
        );

        assert!(state.attendance.summary.is_none());
        assert!(!state.attendance.loading);
        assert_eq!(state.attendance.message, QR_TOKEN_EXPIRED);
        assert_eq!(state.status, QR_TOKEN_EXPIRED);
        assert!(state.last_error.is_none());
        assert!(state.worker.take_typed_labels().is_empty());
        assert!(!state.auto_login.refresh_attempted);
    }

    #[test]
    fn scanned_attendance_waits_for_a_ready_live_session() {
        let mut state = live_state();
        state.enter_live("Live Student");
        let _ = state.worker.take_typed_labels();

        // A sign-in/refresh round-trip is still in flight: queue the token
        // instead of sending AttendanceInfo with an unsettled client.
        state.sso.pending = true;
        state.submit_attendance_scan("scanned-token".to_owned());
        assert!(state.worker.take_typed_labels().is_empty());
        assert!(state.waiting_for_scan());
        assert_eq!(state.screen, Screen::Attendance);
        assert!(state.attendance.message.contains("Waiting for the session"));

        state.sso.pending = false;
        state.poll_pending_scan();
        assert!(!state.waiting_for_scan());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Attendance info".to_owned()]
        );
        assert!(state.attendance.loading);

        // A new scan while waiting replaces the old token rather than
        // dispatching twice.
        state.sso.pending = true;
        state.submit_attendance_scan("first-token".to_owned());
        state.submit_attendance_scan("second-token".to_owned());
        assert!(state.worker.take_typed_labels().is_empty());
        state.sso.pending = false;
        state.poll_pending_scan();
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Attendance info".to_owned()]
        );

        // Signing out must discard a queued scan.
        state.sso.pending = true;
        state.submit_attendance_scan("third-token".to_owned());
        assert!(state.waiting_for_scan());
        state.logout();
        assert!(!state.waiting_for_scan());
    }

    #[test]
    fn attendance_info_starts_one_summary_request_and_builds_the_scan_summary() {
        use apprewrite_core::model::{
            AttendanceInfo, AttendanceStructure, ClassAttendance, ClassAttendanceList, ClassInfo,
        };

        let mut state = live_state();
        state.enter_live("Live Student");
        state.view.classes.push(marked_class("class-1"));
        let info = AttendanceInfoOutput {
            attendance_structure: Some(AttendanceStructure {
                attendance_info: AttendanceInfo {
                    attendance_primary_key: "fallback-attendance".to_owned(),
                    attendance_status_label: "Late".to_owned(),
                    ..Default::default()
                },
                class_info: ClassInfo {
                    primary_key: "class-1".to_owned(),
                    ..Default::default()
                },
                ..Default::default()
            }),
            is_success: true,
            ..Default::default()
        };
        state.apply_typed("Attendance info", TypedValue::AttendanceInfo(Some(info)));
        assert!(state.attendance.loading);
        assert_eq!(state.attendance.pending_class_key, "class-1");
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Attendance summary".to_owned()]
        );

        let mut rows = Vec::new();
        for _ in 0..10 {
            rows.push(ClassAttendance {
                status_attendance_id: apprewrite_core::model::ATTENDANCE_PRESENT,
                status_attendance_label: "Present".to_owned(),
                ..Default::default()
            });
        }
        for _ in 0..5 {
            rows.push(ClassAttendance {
                status_attendance_id: apprewrite_core::model::ATTENDANCE_UNMARKED,
                status_attendance_label: "Unmarked".to_owned(),
                ..Default::default()
            });
        }
        let details = ClassDetails {
            description: "CYBER OPS & THREAT INTEL".to_owned(),
            module_id: "m1".to_owned(),
            attendance_status_label: "Late".to_owned(),
            student_attendance_id: String::new(),
            student_remark: "Bus delay".to_owned(),
            ..Default::default()
        };
        let attendance = ModuleAttendance {
            list: ClassAttendanceList { list: rows },
            percentage: 0.9333333333333333,
            ..Default::default()
        };
        state.apply_typed(
            "Attendance summary",
            TypedValue::AttendanceSummary {
                class_key: "class-1".to_owned(),
                details,
                attendance,
            },
        );

        let summary = state.attendance.summary.as_ref().unwrap();
        assert!(!state.attendance.loading);
        assert_eq!(summary.description, "CYBER OPS & THREAT INTEL");
        assert_eq!(summary.student_attendance_id, "fallback-attendance");
        assert_eq!(summary.status, "Late");
        assert!(summary.is_late());
        assert!(summary.has_remark());
        assert_eq!(state.attendance.remark_draft, "Bus delay");
        let lessons = summary.lessons.unwrap();
        assert_eq!(
            (lessons.attended, lessons.absent, lessons.unmarked),
            (10, 0, 5)
        );
        assert_eq!(lessons.skips, 4);
        // "Late" by label is a check-in, so the class is marked attended.
        assert_eq!(kind(&state, "class-1"), Some(AttendanceRowKind::Attended));
        assert_eq!(kind(&state, "class-2"), None);

        assert!(state.open_attendance_remark());
        state.attendance.remark_draft = "Bus delay".to_owned();
        assert!(state.submit_attendance_remark());
        assert_eq!(
            state.worker.take_typed_labels(),
            vec!["Attendance remark".to_owned()]
        );

        state.dismiss_attendance_summary();
        assert!(state.attendance_summary().is_none());
        assert!(!state.attendance_remark_open());
        assert_eq!(kind(&state, "class-1"), Some(AttendanceRowKind::Attended));

        state.logout();
        assert_eq!(kind(&state, "class-1"), None);
    }
}
