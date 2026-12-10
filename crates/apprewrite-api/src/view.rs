//! The single data source rendered by screens.
//!
//! Rows are produced only by mapping `apprewrite-core` DTOs after typed core calls
//! succeed. This module does NOT parse server JSON: field interpretation
//! belongs to `apprewrite-core`.

use std::collections::HashSet;

use chrono::{DateTime, Local, NaiveDate, TimeZone};
use serde_json::Value;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};

use apprewrite_core::model::{
    CardInfo, ClassDetails, ClassInfo, ExamResults, ModuleAttendance, ModuleListEntry,
    NotificationDetails, NotificationKind, NotificationListEntry, OutstandingBalance,
    StudentNotificationReminder, StudentTests, TermPeriodInfo,
};

use crate::model::{
    AttendanceRowKind, AttendanceSummary, ClassKind, ClassTeacher, NotifKind, TimetableTests,
    UiAttendanceClass, UiClass, UiExamResult, UiModule, UiModuleResult, UiNotification, UiPoll,
    UiPollOption, UiPollQuestion, UiStudent, UiTermPeriod, attendance_remark_id,
    attendance_row_kind, attendance_tone, clock_minutes, lesson_summary, order_modules,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataView {
    #[default]
    Empty,
    Live,
}

/// Teacher lookup state for one live class. API-owned so UI crates can render
/// the inline pending/loaded/unavailable sheet without importing a service type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassDetailsState {
    Pending,
    Loaded(Vec<ClassTeacher>),
    Unavailable,
}

#[derive(Debug, Clone, Default)]
pub struct ViewData {
    pub source: DataView,
    pub student: UiStudent,
    pub classes: Vec<UiClass>,
    pub modules: Vec<UiModule>,
    pub term_period: Option<UiTermPeriod>,
    /// Attendance rows for the single module currently opened from Modules.
    pub attendance_module: String,
    pub attendance_percent: f64,
    pub attendance_period: String,
    pub attendance_classes: Vec<UiAttendanceClass>,
    pub notifications: Vec<UiNotification>,
    pub notifications_blocked: bool,
    pub exam: UiExamResult,
    pub balance_total: String,
    pub balance_note: String,
    pub payment_url: String,
    pub card_has_photo: bool,
    pub card_has_barcode: bool,
    pub notices: Vec<String>,
}

impl ViewData {
    pub fn live() -> Self {
        Self {
            source: DataView::Live,
            ..Default::default()
        }
    }

    pub fn notice(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !self.notices.contains(&message) {
            self.notices.push(message);
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
            && self.modules.is_empty()
            && self.notifications.is_empty()
            && self.exam.modules.is_empty()
            && self.balance_total.is_empty()
            && self.student.name.is_empty()
    }
}

/// OutSystems returns instants such as `2026-11-27T06:00Z` (UTC, no seconds).
/// Normalise that shape, then convert to the device's local timezone before
/// deriving the calendar date and clock time used by the Home timeline.
fn local_instant(text: &str) -> Option<DateTime<Local>> {
    let mut value = text.trim().replace(' ', "T");
    if value.ends_with('Z') || value.ends_with('z') {
        value.pop();
        value.push_str("+00:00");
    }
    if value.len() > 16 {
        let rest = &value[16..];
        if (rest.starts_with('+') || rest.starts_with('-')) && !rest[1..].contains(':') {
            // +0000 style offset; RFC3339 needs the colon.
            value.insert(19, ':');
        } else if rest.starts_with('+') || rest.starts_with('-') {
            value.insert_str(16, ":00");
        }
    }
    DateTime::parse_from_rfc3339(&value)
        .ok()
        .map(|instant| instant.with_timezone(&Local))
}

/// Parse a server class timestamp as a device-local instant. Explicit `Z` or
/// numeric offsets keep their exact instant; a naive server value is
/// interpreted in the device timezone, matching the week board. Used by both
/// the board mapper and the IPL reminder planner so a lesson cannot be
/// displayed at one time and scheduled at another.
pub fn local_datetime(text: &str) -> Option<DateTime<Local>> {
    if let Some(local) = local_instant(text) {
        return Some(local);
    }
    let trimmed = text.split('.').next().unwrap_or(text).trim();
    for format in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(trimmed, format) {
            return Local.from_local_datetime(&dt).earliest();
        }
    }
    None
}

fn timestamp(text: &str) -> Option<(NaiveDate, String)> {
    if let Some(local) = local_datetime(text) {
        return Some((local.date_naive(), local.format("%H:%M").to_string()));
    }
    let trimmed = text.split('.').next().unwrap_or(text).trim();
    for format in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d",
        "%d/%m/%Y %H:%M:%S",
        "%d/%m/%Y",
    ] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(trimmed, format) {
            return Some((dt.date(), dt.format("%H:%M").to_string()));
        }
        if let Ok(date) = NaiveDate::parse_from_str(trimmed, format) {
            return Some((date, time_part(trimmed)));
        }
    }
    let prefix: String = trimmed.chars().take(10).collect();
    NaiveDate::parse_from_str(&prefix, "%Y-%m-%d")
        .ok()
        .map(|date| (date, time_part(trimmed)))
}

fn time_part(text: &str) -> String {
    let bytes = text.as_bytes();
    for index in 0..bytes.len().saturating_sub(4) {
        if bytes[index].is_ascii_digit()
            && bytes[index + 1].is_ascii_digit()
            && bytes[index + 2] == b':'
            && bytes[index + 3].is_ascii_digit()
            && bytes[index + 4].is_ascii_digit()
        {
            return text[index..index + 5].to_owned();
        }
    }
    String::new()
}

fn class_kind(kind: apprewrite_core::model::ClassType) -> Option<ClassKind> {
    match kind {
        apprewrite_core::model::ClassType::Ipl => Some(ClassKind::Ipl),
        apprewrite_core::model::ClassType::Oal => Some(ClassKind::Oal),
        apprewrite_core::model::ClassType::CommonTest => Some(ClassKind::CommonTest),
        apprewrite_core::model::ClassType::Exam => Some(ClassKind::Exam),
        apprewrite_core::model::ClassType::Unknown(_) => None,
    }
}

/// Map the class-details staff list to display rows. Empty records are
/// dropped, so an empty list stays empty instead of inventing a teacher.
pub fn class_teachers(details: &ClassDetails) -> Vec<ClassTeacher> {
    details
        .staff_info
        .iter()
        .filter_map(|staff| {
            let name = staff.staff_name.trim();
            let email = staff.staff_email.trim();
            if name.is_empty() && email.is_empty() {
                return None;
            }
            Some(ClassTeacher {
                name: name.to_owned(),
                email: email.to_owned(),
            })
        })
        .collect()
}

fn notification_kind(kind: NotificationKind) -> NotifKind {
    match kind {
        NotificationKind::Notification => NotifKind::Notification,
        NotificationKind::QuickPoll => NotifKind::QuickPoll,
        NotificationKind::ClassNotify => NotifKind::ClassNotice,
        NotificationKind::System => NotifKind::System,
        NotificationKind::Unknown(_) => NotifKind::Unknown,
    }
}

fn has_bytes(value: &Option<Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(other) => !other.to_string().is_empty(),
    }
}

/// Decode the student barcode blob into validated PNG bytes.
///
/// `ActionGetCardInfo` returns `StudentBarcode` as base64 text (a data URI is
/// tolerated) and the verified live value is a PNG. Byte arrays are accepted
/// for the manual session-import path. Unknown shapes fail closed, and the
/// value itself is never logged.
pub fn barcode_png(value: Option<&Value>) -> Option<Vec<u8>> {
    let bytes = match value? {
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            let payload = text.split_once(',').map(|(_, rest)| rest).unwrap_or(text);
            let compact: String = payload.chars().filter(|ch| !ch.is_whitespace()).collect();
            [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD]
                .into_iter()
                .find_map(|engine| engine.decode(&compact).ok())?
        }
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_u64().and_then(|byte| u8::try_from(byte).ok()))
            .collect::<Option<Vec<u8>>>()?,
        _ => return None,
    };
    validate_barcode_png(bytes)
}

pub fn validate_barcode_png(bytes: Vec<u8>) -> Option<Vec<u8>> {
    if bytes.is_empty() || image::load_from_memory(&bytes).is_err() {
        return None;
    }
    Some(bytes)
}

// ---------------------------------------------------------------------------
// DTO -> UI mapping. No server field names appear below.
// ---------------------------------------------------------------------------

/// Why a `ClassInfo` row cannot become a display class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClassInfoIssue {
    MissingStart,
    UnknownKind,
}

/// The single `ClassInfo` -> `UiClass` interpretation used by the week board
/// and the CT/Exams/OAL panel. `fallback_kind` is only a grouping hint (the CT
/// and exam lists already know their kind); a server-provided type always wins.
fn ui_class_from_class_info(
    dto: &ClassInfo,
    fallback_kind: Option<ClassKind>,
) -> Result<UiClass, ClassInfoIssue> {
    let (date, start) = timestamp(&dto.start_time).ok_or(ClassInfoIssue::MissingStart)?;
    let end = local_instant(&dto.end_time)
        .map(|local| local.format("%H:%M").to_string())
        .unwrap_or_else(|| time_part(&dto.end_time));
    let kind = class_kind(dto.class_type())
        .or(fallback_kind)
        .ok_or(ClassInfoIssue::UnknownKind)?;
    Ok(UiClass {
        key: dto.primary_key.clone(),
        date,
        subject: dto.subject.clone(),
        location: dto.location.clone(),
        start,
        end,
        kind,
        seat: dto.seat_no.clone(),
        // Core's ClassInfo has no ModuleId; do not guess it.
        module_id: String::new(),
        repeat_weekly: false,
    })
}

/// Live schedule rows as display classes, without notices. This is the list
/// kept in an account's schedule cache; unusable rows are dropped.
pub fn schedule_classes(dtos: &[ClassInfo]) -> Vec<UiClass> {
    let mut classes: Vec<UiClass> = Vec::new();
    for dto in dtos {
        if let Ok(class) = ui_class_from_class_info(dto, None)
            && !classes.iter().any(|row| row.key == class.key)
        {
            classes.push(class);
        }
    }
    classes
}

/// The class an attendance QR reply names, as a display class for timetable
/// matching. Its kind is only a placeholder.
pub fn scanned_class(dto: &ClassInfo) -> Option<UiClass> {
    ui_class_from_class_info(dto, Some(ClassKind::Ipl)).ok()
}

pub fn map_schedule(dtos: &[ClassInfo], view: &mut ViewData) {
    let mut skipped = 0;
    for dto in dtos {
        match ui_class_from_class_info(dto, None) {
            // The board is keyed by the server primary key: a repeated read or
            // an OAL row that already landed must not add a second copy.
            Ok(class) if !view.classes.iter().any(|row| row.key == class.key) => {
                view.classes.push(class);
            }
            Ok(_) => {}
            Err(ClassInfoIssue::MissingStart) => skipped += 1,
            Err(ClassInfoIssue::UnknownKind) => {
                view.notice("Live schedule: a class had an unknown ClassTypeId and was skipped.");
            }
        }
    }
    if skipped > 0 {
        view.notice(format!(
            "Live schedule: {skipped} class(es) skipped because StartTime was missing or unparseable."
        ));
    }
}

/// Map the CT and exam lists into the panel's single `CT & Exam` list. The two
/// server lists are merged, deduplicated by primary key and sorted by date and
/// time. Only the same timetable occurrence is excluded when it is already on
/// the main week board; a module's CT shares its key with the module's lesson
/// but is a different row at a different time.
pub fn map_timetable_tests(
    tests: &StudentTests,
    board: &HashSet<crate::model::BoardSlot>,
) -> TimetableTests {
    let mut rows = extra_classes(&tests.ct_list, ClassKind::CommonTest);
    rows.extend(extra_classes(&tests.exam_list, ClassKind::Exam));
    let mut seen = HashSet::new();
    rows.retain(|class| seen.insert(class.key.clone()));
    rows.sort_by_key(|class| (class.date, clock_minutes(&class.start).unwrap_or(u32::MAX)));
    let mut mapped = TimetableTests {
        tests: rows,
        ct_released: tests.is_ct_released,
        exam_released: tests.is_exam_released,
        ct_list_had_rows: !tests.ct_list.is_empty(),
        exam_list_had_rows: !tests.exam_list.is_empty(),
    };
    mapped.remove_board_duplicates(board);
    mapped
}

/// Merge the OAL read into the main week board. OAL is an internal delivery
/// type with no tag, but its classes belong on the same board as IPL; rows
/// already present by key are not added twice.
pub fn map_oal_classes(dtos: &[ClassInfo], view: &mut ViewData) {
    for dto in dtos {
        let Ok(class) = ui_class_from_class_info(dto, Some(ClassKind::Oal)) else {
            continue;
        };
        if !view.classes.iter().any(|row| row.key == class.key) {
            view.classes.push(class);
        }
    }
}

fn extra_classes(rows: &[ClassInfo], kind: ClassKind) -> Vec<UiClass> {
    rows.iter()
        .filter_map(|row| ui_class_from_class_info(row, Some(kind)).ok())
        .collect()
}

pub fn map_modules(dtos: &[ModuleListEntry], view: &mut ViewData) {
    let mut modules = Vec::with_capacity(dtos.len());
    for dto in dtos {
        modules.push(UiModule {
            id: dto.module_primary_key.clone(),
            code: dto.module_primary_key.clone(),
            name: dto.description.clone(),
            // Core keeps the captured server fraction (0.0–1.0); the UI
            // progress bar and label are percentages.
            attendance_rate: (dto.attendance_rate * 100.0).clamp(0.0, 100.0),
            has_ipl: dto.has_ipl,
            has_oal: dto.has_oal,
            examinable: dto.is_examinable,
        });
    }
    view.modules = order_modules(modules);
}

pub fn map_term_period(dto: &TermPeriodInfo, view: &mut ViewData) {
    let start = local_instant(&dto.term_begin_date)
        .map(|local| local.format("%d %b %Y").to_string())
        .unwrap_or_else(|| dto.term_begin_date.clone());
    let end = local_instant(&dto.term_end_date)
        .map(|local| local.format("%d %b %Y").to_string())
        .unwrap_or_else(|| dto.term_end_date.clone());
    let grade_cap = dto
        .grade_cap_date
        .get(..10)
        .and_then(|prefix| NaiveDate::parse_from_str(prefix, "%Y-%m-%d").ok())
        .map(|date| date.format("%d %b %Y").to_string())
        .unwrap_or_else(|| dto.grade_cap_date.clone());
    let freeze = dto
        .freeze_date
        .get(..10)
        .and_then(|prefix| NaiveDate::parse_from_str(prefix, "%Y-%m-%d").ok())
        .map(|date| date.format("%d %b %Y").to_string())
        .unwrap_or_else(|| dto.freeze_date.clone());
    let mut label = format!("Semester {start} – {end}");
    if !freeze.is_empty() {
        label.push_str(&format!(" · freeze {freeze}"));
    }
    view.term_period = Some(UiTermPeriod { label, grade_cap });
}

/// Map `DataActionGetAttendanceList`. Rows whose start time cannot be parsed
/// are skipped with a notice rather than shown at a guessed date.
pub fn map_module_attendance(module_id: &str, dto: &ModuleAttendance, view: &mut ViewData) {
    view.attendance_module = module_id.to_owned();
    view.attendance_percent = (dto.percentage * 100.0).clamp(0.0, 100.0);
    view.attendance_period = dto.period.clone();
    view.attendance_classes.clear();
    let mut skipped = 0;
    for row in &dto.list.list {
        let Some((date, start)) = timestamp(&row.start_date_time) else {
            skipped += 1;
            continue;
        };
        let end = local_instant(&row.end_date_time)
            .map(|local| local.format("%H:%M").to_string())
            .unwrap_or_else(|| time_part(&row.end_date_time));
        view.attendance_classes.push(UiAttendanceClass {
            key: row.primary_key.clone(),
            description: row.class_description.clone(),
            date,
            start,
            end,
            status: row.status_attendance_label.clone(),
            status_id: row.status_attendance_id,
            marked_on: row.marked_on.clone(),
            changed: row.has_status_update,
        });
    }
    view.attendance_classes
        .sort_by_key(|row| (row.date, row.start.clone()));
    if skipped > 0 {
        view.notice(format!(
            "Module attendance: {skipped} class row(s) skipped because StartDateTime was missing or unparseable."
        ));
    }
}

pub fn map_card(dto: &CardInfo, view: &mut ViewData) {
    if dto.student.name.is_empty() {
        // Keep any previous identity. The state layer treats a nameless
        // CardInfo on a live session as a degraded-session signal; a global
        // notice here would repeat on every screen without being actionable.
        return;
    }
    view.student = UiStudent {
        id: dto.student.student_id.clone(),
        name: dto.student.name.clone(),
        number: dto.student.student_number.clone(),
        course: dto.student.student_course.clone(),
        school: dto.student.student_school.clone(),
    };
    view.card_has_photo = has_bytes(&dto.student.student_photo);
    view.card_has_barcode = has_bytes(&dto.student.student_barcode);
    view.notice(format!(
        "Live eCard: photo bytes {}; barcode {}.",
        if view.card_has_photo {
            "received"
        } else {
            "not received"
        },
        if view.card_has_barcode {
            "received"
        } else {
            "not received"
        }
    ));
}

pub fn map_notifications(entries: &[NotificationListEntry], view: &mut ViewData) {
    view.notifications.clear();
    for entry in entries {
        let dto = &entry.notification;
        let student = &entry.notification_student;
        view.notifications.push(UiNotification {
            id: dto.id,
            title: dto.title.clone(),
            body: dto.body.clone(),
            kind: notification_kind(dto.kind()),
            date: dto.start_date_time.clone(),
            mandatory: dto.is_mandatory,
            opened: student.notification_is_opened,
            acknowledged: student.has_acknowlegded_notification,
            poll: None,
        });
    }
}

/// Replaces the matching live notification with the typed detail and maps every
/// quick-poll question and answer option, preserving core ids for submission.
pub fn map_notification_detail(dto: &NotificationDetails, view: &mut ViewData) {
    let Some(notification) = &dto.notification else {
        view.notice("Live notification detail: core returned no notification.");
        return;
    };
    let mut questions = Vec::new();
    for list in &dto.quick_poll {
        for question in &list.questions {
            let mut options = list
                .answer_option_list
                .iter()
                .filter(|option| option.question_id == question.id)
                .map(|option| UiPollOption {
                    answer_id: option.id,
                    value: option.value.clone(),
                })
                .collect::<Vec<_>>();
            // Tolerate a flat answer list when the server omits question ids.
            if options.is_empty() && list.questions.len() == 1 {
                options = list
                    .answer_option_list
                    .iter()
                    .map(|option| UiPollOption {
                        answer_id: option.id,
                        value: option.value.clone(),
                    })
                    .collect();
            }
            if options.is_empty() {
                view.notice(format!(
                    "Live quick poll: question {} had no answer options; it cannot be answered.",
                    question.id
                ));
            }
            questions.push(UiPollQuestion {
                question_id: question.id,
                question: question.question_value.clone(),
                options,
            });
        }
    }
    let poll = if questions.is_empty() {
        None
    } else {
        Some(UiPoll { questions })
    };
    if let Some(existing) = view
        .notifications
        .iter_mut()
        .find(|item| item.id == notification.id)
    {
        existing.title = notification.title.clone();
        existing.body = notification.body.clone();
        existing.kind = notification_kind(notification.kind());
        existing.date = notification.start_date_time.clone();
        existing.mandatory = notification.is_mandatory;
        existing.poll = poll;
    } else {
        view.notifications.push(UiNotification {
            id: notification.id,
            title: notification.title.clone(),
            body: notification.body.clone(),
            kind: notification_kind(notification.kind()),
            date: notification.start_date_time.clone(),
            mandatory: notification.is_mandatory,
            opened: false,
            acknowledged: false,
            poll,
        });
    }
}

pub fn map_exam(dto: &ExamResults, view: &mut ViewData) {
    if !dto.error_msg.is_empty() {
        view.notice(format!("Live exams: server reported {}", dto.error_msg));
    }
    let Some(result) = dto.exam_result_data.exam_results.first() else {
        view.notice("Live exams: core returned no exam result rows.");
        return;
    };
    view.exam = UiExamResult {
        career: result.career.clone(),
        program: result.program_description.clone(),
        exam_date: result.exam_date_display.clone(),
        curr_gpa: result.curr_gpa.clone(),
        cum_gpa: result.cum_gpa.clone(),
        grad_gpa: result.grad_gpa.clone(),
        credits: result.sem_credits_obtained.clone(),
        semester: result.sem_of_study.clone(),
        modules: result
            .modules
            .iter()
            .map(|module| UiModuleResult {
                code: module.module_id.clone(),
                name: module.module_name.clone(),
                grade: module.grade.clone(),
                credits: module.credits.clone(),
            })
            .collect(),
    };
}

pub fn map_balance(dto: &OutstandingBalance, view: &mut ViewData) {
    view.balance_total = dto.outstanding_fee.total_outstanding.clone();
    view.balance_note = dto.outstanding_fee.description.clone();
    view.payment_url = dto.make_payment_url.clone();
}

pub fn map_reminder(dto: &StudentNotificationReminder, view: &mut ViewData) {
    // The Home reminder card is gone; only the server-side block is actionable.
    if dto.is_blocked_npgo {
        view.notice("Live reminder: this student is blocked from NPGo notifications.");
    }
}

/// Build the scanned lesson summary from `ClassDetails` and the module
/// attendance rows. The scanned class key is not part of the display model, and
/// the scanned QR token is never used as an attendance id.
pub fn map_attendance_summary(
    class: &ClassDetails,
    attendance: &ModuleAttendance,
    fallback_attendance_id: &str,
    fallback_status: &str,
) -> AttendanceSummary {
    let (date, start) = attendance_datetime(&class.start_date_time).unwrap_or_else(|| {
        (
            class
                .start_date_time
                .get(..10)
                .unwrap_or_default()
                .to_owned(),
            String::new(),
        )
    });
    let end = attendance_datetime(&class.end_date_time)
        .map(|(_, time)| time)
        .unwrap_or_else(|| time_part(&class.end_date_time));

    let mut attended = 0;
    let mut absent = 0;
    let mut unmarked = 0;
    for row in &attendance.list.list {
        match attendance_row_kind(row.status_attendance_id, &row.status_attendance_label) {
            AttendanceRowKind::Attended => attended += 1,
            AttendanceRowKind::Absent => absent += 1,
            AttendanceRowKind::Unmarked => unmarked += 1,
        }
    }
    let lessons = lesson_summary(attended, absent, unmarked);
    let percentage = (attendance.percentage * 100.0).clamp(0.0, 100.0);
    let status = if class.attendance_status_label.trim().is_empty() {
        fallback_status.trim().to_owned()
    } else {
        class.attendance_status_label.trim().to_owned()
    };

    AttendanceSummary {
        description: class.description.clone(),
        date,
        start,
        end,
        location: class.location.clone(),
        status,
        status_id: class.attendance_status_id,
        student_remark: class.student_remark.clone(),
        student_attendance_id: attendance_remark_id(
            &class.student_attendance_id,
            fallback_attendance_id,
        )
        .to_owned(),
        module_id: class.module_id.clone(),
        percentage,
        lessons,
        tone: attendance_tone(percentage, lessons),
    }
}

fn attendance_datetime(text: &str) -> Option<(String, String)> {
    local_instant(text)
        .map(|local| {
            (
                local.format("%a %d %b %Y").to_string(),
                local.format("%H:%M").to_string(),
            )
        })
        .or_else(|| {
            timestamp(text).map(|(date, time)| (date.format("%a %d %b %Y").to_string(), time))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use apprewrite_core::model::{Notification, NotificationListEntry, NotificationStudent};

    fn class(subject: &str) -> ClassInfo {
        ClassInfo {
            primary_key: "live-1".into(),
            subject: subject.into(),
            start_time: "2026-11-24T09:00:00".into(),
            end_time: "2026-11-24T10:30:00".into(),
            class_type_id: apprewrite_core::model::CLASS_TYPE_IPL,
            ..Default::default()
        }
    }

    #[test]
    fn class_teachers_trim_contacts_and_keep_an_empty_list_empty() {
        use apprewrite_core::model::StaffInfo;

        let details = ClassDetails {
            staff_info: vec![
                StaffInfo {
                    staff_name: "  Ms Ada Lee ".into(),
                    staff_email: " ada.lee@np.edu.sg ".into(),
                },
                StaffInfo {
                    staff_name: "Mr Bo Tan".into(),
                    staff_email: String::new(),
                },
                StaffInfo {
                    staff_name: "   ".into(),
                    staff_email: "   ".into(),
                },
            ],
            ..Default::default()
        };
        let teachers = class_teachers(&details);
        assert_eq!(teachers.len(), 2);
        assert_eq!(teachers[0].name, "Ms Ada Lee");
        assert_eq!(teachers[0].email, "ada.lee@np.edu.sg");
        assert_eq!(teachers[1].name, "Mr Bo Tan");
        assert_eq!(teachers[1].email, "");

        assert!(class_teachers(&ClassDetails::default()).is_empty());
    }

    #[test]
    fn maps_every_quick_poll_question_and_answer_id() {
        use apprewrite_core::model::{
            QuickPollAnswerOption, QuickPollQuestion, QuickPollQuestionList,
        };

        let detail = apprewrite_core::model::NotificationDetails {
            notification: Some(Notification {
                id: 7,
                ..Default::default()
            }),
            quick_poll: vec![QuickPollQuestionList {
                questions: vec![
                    QuickPollQuestion {
                        id: 11,
                        question_value: "First?".into(),
                        ..Default::default()
                    },
                    QuickPollQuestion {
                        id: 12,
                        question_value: "Second?".into(),
                        ..Default::default()
                    },
                ],
                answer_option_list: vec![
                    QuickPollAnswerOption {
                        id: 101,
                        question_id: 11,
                        value: "Yes".into(),
                        ..Default::default()
                    },
                    QuickPollAnswerOption {
                        id: 102,
                        question_id: 12,
                        value: "No".into(),
                        ..Default::default()
                    },
                ],
            }],
        };

        let mut view = ViewData::live();
        map_notification_detail(&detail, &mut view);
        let poll = view.notifications[0].poll.as_ref().expect("poll mapped");
        assert_eq!(poll.questions.len(), 2);
        assert_eq!(poll.questions[0].question_id, 11);
        assert_eq!(poll.questions[1].question_id, 12);
        assert_eq!(poll.questions[0].options[0].answer_id, 101);
        assert_eq!(poll.questions[1].options[0].answer_id, 102);
    }

    #[test]
    fn live_view_starts_empty_and_is_populated_only_by_core_dtos() {
        let mut live = ViewData::live();
        assert_eq!(live.source, DataView::Live);
        assert!(live.is_empty());
        assert!(live.classes.is_empty());
        assert!(live.notifications.is_empty());

        map_schedule(&[class("Live class")], &mut live);
        assert_eq!(live.classes[0].subject, "Live class");
        assert!(!live.is_empty());

        live.clear();
        assert_eq!(live.source, DataView::Empty);
        assert!(live.is_empty());
    }

    #[test]
    fn barcode_base64_decodes_to_validated_png_bytes() {
        // 1x1 transparent PNG.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let decoded = barcode_png(Some(&Value::String(png.to_owned()))).expect("valid PNG");
        assert_eq!(&decoded[..8], b"\x89PNG\r\n\x1a\n");

        // A data URI prefix is tolerated, as is a byte array.
        let data_uri = format!("data:image/png;base64,{png}");
        assert!(barcode_png(Some(&Value::String(data_uri))).is_some());
        let bytes = Value::Array(
            decoded
                .iter()
                .map(|byte| Value::from(u64::from(*byte)))
                .collect(),
        );
        assert!(barcode_png(Some(&bytes)).is_some());

        // Invalid base64, valid base64 that is not an image, and an unknown
        // shape all fail closed instead of storing junk.
        assert!(barcode_png(Some(&Value::String("not base64!!!".into()))).is_none());
        assert!(barcode_png(Some(&Value::String("aGVsbG8=".into()))).is_none());
        assert!(barcode_png(Some(&Value::Object(Default::default()))).is_none());
        assert!(barcode_png(None).is_none());
    }

    #[test]
    fn utc_class_times_convert_to_device_local_timezone() {
        let start = "2026-11-27T06:00Z";
        let end = "2026-11-27T07:00Z";
        // chrono's RFC3339 parser needs seconds; the server omits them.
        let normalize = |value: &str| format!("{}:00+00:00", value.trim_end_matches('Z'));
        let expected_start = chrono::DateTime::parse_from_rfc3339(&normalize(start))
            .unwrap()
            .with_timezone(&Local);
        let expected_end = chrono::DateTime::parse_from_rfc3339(&normalize(end))
            .unwrap()
            .with_timezone(&Local);
        let dto = ClassInfo {
            start_time: start.into(),
            end_time: end.into(),
            ..class("UTC class")
        };
        let mut view = ViewData::live();
        map_schedule(&[dto], &mut view);
        assert_eq!(view.classes[0].date, expected_start.date_naive());
        assert_eq!(
            view.classes[0].start,
            expected_start.format("%H:%M").to_string()
        );
        assert_eq!(
            view.classes[0].end,
            expected_end.format("%H:%M").to_string()
        );
    }

    #[test]
    fn maps_core_dtos_without_parsing_server_json() {
        let mut view = ViewData::live();
        map_schedule(&[class("Live class")], &mut view);
        assert_eq!(view.classes.len(), 1);
        assert_eq!(view.classes[0].subject, "Live class");
        assert_eq!(view.classes[0].start, "09:00");
        assert!(view.classes[0].module_id.is_empty());

        let module = ModuleListEntry {
            module_primary_key: "CSD101".into(),
            description: "Programming".into(),
            attendance_rate: 0.925,
            ..Default::default()
        };
        map_modules(&[module], &mut view);
        assert_eq!(view.modules[0].attendance_rate, 92.5);

        let mut card = CardInfo::default();
        card.student.name = "Live Student".into();
        card.student.student_number = "S999".into();
        card.student.student_photo = Some(Value::String("bytes".into()));
        map_card(&card, &mut view);
        assert_eq!(view.student.name, "Live Student");
        assert!(view.card_has_photo);
        assert!(!view.card_has_barcode);

        let entry = NotificationListEntry {
            notification_student: NotificationStudent {
                notification_id: 42,
                notification_is_opened: true,
                ..Default::default()
            },
            notification: Notification {
                id: 42,
                title: "Live notice".into(),
                notification_type_id: apprewrite_core::model::NOTIFICATION_TYPE_QUICK_POLL,
                ..Default::default()
            },
        };
        map_notifications(&[entry], &mut view);
        assert_eq!(view.notifications[0].title, "Live notice");
        assert_eq!(view.notifications[0].kind, NotifKind::QuickPoll);
        assert!(view.notifications[0].opened);

        let mut balance = OutstandingBalance::default();
        balance.outstanding_fee.total_outstanding = "S$ 10.00".into();
        balance.make_payment_url = "https://example.invalid/pay".into();
        map_balance(&balance, &mut view);
        assert_eq!(view.balance_total, "S$ 10.00");
        assert_eq!(view.payment_url, "https://example.invalid/pay");

        let bad = ClassInfo::default();
        let before = view.notices.len();
        map_schedule(&[bad], &mut view);
        assert!(view.notices.len() > before);
    }

    #[test]
    fn map_modules_pushes_oal_only_modules_to_the_bottom() {
        fn dto(id: &str, has_ipl: bool, has_oal: bool) -> ModuleListEntry {
            ModuleListEntry {
                module_primary_key: id.into(),
                description: id.into(),
                has_ipl,
                has_oal,
                ..Default::default()
            }
        }

        let mut view = ViewData::live();
        map_modules(
            &[
                dto("IPL+OAL", true, true),
                dto("OAL only", false, true),
                dto("IPL only", true, false),
                dto("untagged", false, false),
            ],
            &mut view,
        );
        let ids: Vec<&str> = view.modules.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["IPL+OAL", "IPL only", "untagged", "OAL only"]);
    }

    #[test]
    fn timetable_tests_merge_sort_dedupe_and_suppress_board_duplicates() {
        use apprewrite_core::model::{CLASS_TYPE_CT, CLASS_TYPE_EXAM, ClassInfo, StudentTests};

        fn row(key: &str, subject: &str, start: &str, type_id: i64, seat: &str) -> ClassInfo {
            ClassInfo {
                primary_key: key.into(),
                subject: subject.into(),
                location: "BLK 1".into(),
                start_time: start.into(),
                end_time: start.into(),
                class_type_id: type_id,
                seat_no: seat.into(),
                ..Default::default()
            }
        }

        let tests = StudentTests {
            is_exam_released: true,
            is_ct_released: false,
            ct_list: vec![
                row(
                    "ct-late",
                    "LATE CT",
                    "2026-12-02T14:00:00",
                    CLASS_TYPE_CT,
                    "C2",
                ),
                row(
                    "board-ct",
                    "BOARD CT",
                    "2026-12-01T09:00:00",
                    CLASS_TYPE_CT,
                    "C3",
                ),
                row("ct-early", "EARLY CT", "2026-12-01T09:00:00", 0, "C1"),
                row("shared", "SHARED", "2026-12-06T09:00:00", CLASS_TYPE_CT, ""),
                row("ct-bad", "NO TIME", "", CLASS_TYPE_CT, ""),
            ],
            exam_list: vec![
                row(
                    "exam-2",
                    "EXAM TWO",
                    "2026-12-05T09:00:00",
                    CLASS_TYPE_EXAM,
                    "",
                ),
                row(
                    "exam-1",
                    "EXAM ONE",
                    "2026-12-04T09:00:00",
                    CLASS_TYPE_EXAM,
                    "S1",
                ),
                row(
                    "shared",
                    "SHARED EXAM",
                    "2026-12-06T10:00:00",
                    CLASS_TYPE_EXAM,
                    "",
                ),
            ],
        };
        let board_row = map_timetable_tests(&tests, &HashSet::new())
            .tests
            .into_iter()
            .find(|class| class.key == "board-ct")
            .expect("board row");
        let mapped = map_timetable_tests(&tests, &HashSet::from([board_row.board_slot()]));

        assert!(!mapped.ct_released);
        assert!(mapped.exam_released);
        assert!(!mapped.is_empty());

        // One unified list: CT and exam are interleaved by date/time, the
        // shared key appears once (first CT copy wins), and the board
        // duplicate plus the unparseable row are absent.
        assert_eq!(
            mapped
                .tests
                .iter()
                .map(|class| class.key.as_str())
                .collect::<Vec<_>>(),
            vec!["ct-early", "ct-late", "exam-1", "exam-2", "shared"]
        );
        assert_eq!(mapped.tests[0].kind, ClassKind::CommonTest);
        assert_eq!(mapped.tests[0].seat, "C1", "fallback kind keeps the row");
        assert_eq!(mapped.tests[2].kind, ClassKind::Exam);

        // Rows exist for both sources, so an unreleased flag adds no note on
        // top of a populated unified list.
        assert!(mapped.unreleased().is_empty());
    }

    #[test]
    fn timetable_tests_become_empty_when_every_row_is_on_the_board() {
        use apprewrite_core::model::{CLASS_TYPE_CT, ClassInfo, StudentTests};

        let tests = StudentTests {
            ct_list: vec![ClassInfo {
                primary_key: "ct-1".into(),
                subject: "CT".into(),
                start_time: "2026-12-01T09:00:00".into(),
                class_type_id: CLASS_TYPE_CT,
                ..Default::default()
            }],
            ..Default::default()
        };
        let board_row = map_timetable_tests(&tests, &HashSet::new())
            .tests
            .into_iter()
            .next()
            .expect("ct row");
        let mapped = map_timetable_tests(&tests, &HashSet::from([board_row.board_slot()]));
        assert!(mapped.is_empty());
        assert!(!mapped.ct_released && !mapped.exam_released);
        // The CT source did contain a row (now on the board), so only the
        // genuinely empty exam source is reported as unreleased.
        assert_eq!(mapped.unreleased(), vec!["Exam schedule not released yet."]);

        // A populated exam list with a still-unreleased CT source keeps one
        // inline note without splitting the unified list.
        let exams_only = StudentTests {
            is_exam_released: true,
            is_ct_released: false,
            exam_list: vec![ClassInfo {
                primary_key: "exam-1".into(),
                subject: "EXAM".into(),
                start_time: "2026-12-04T09:00:00".into(),
                class_type_id: apprewrite_core::model::CLASS_TYPE_EXAM,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mapped = map_timetable_tests(&exams_only, &HashSet::new());
        assert_eq!(mapped.tests.len(), 1);
        assert_eq!(mapped.unreleased(), vec!["CT schedule not released yet."]);
    }

    #[test]
    fn timetable_tests_keep_a_same_key_ct_at_a_different_occurrence() {
        use apprewrite_core::model::{CLASS_TYPE_CT, ClassInfo, StudentTests};

        let tests = StudentTests {
            ct_list: vec![ClassInfo {
                primary_key: "ct-1".into(),
                subject: "CT".into(),
                start_time: "2026-12-01T09:00:00".into(),
                class_type_id: CLASS_TYPE_CT,
                ..Default::default()
            }],
            ..Default::default()
        };
        let ct = map_timetable_tests(&tests, &HashSet::new())
            .tests
            .into_iter()
            .next()
            .expect("ct row");
        let mut board = ct.clone();
        board.date += chrono::Duration::days(1);

        let mapped = map_timetable_tests(&tests, &HashSet::from([board.board_slot()]));

        assert_eq!(
            mapped.tests.len(),
            1,
            "a CT on another day is not a board duplicate"
        );
        assert_eq!(mapped.tests[0].key, "ct-1");
    }

    #[test]
    fn oal_classes_join_the_main_board_without_tags_or_duplicates() {
        use apprewrite_core::model::{CLASS_TYPE_OAL, ClassInfo};

        let mut view = ViewData::live();
        view.classes.push(UiClass {
            key: "ipl-1".into(),
            date: NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
            subject: "IPL".into(),
            location: String::new(),
            start: "09:00".into(),
            end: "10:00".into(),
            kind: ClassKind::Ipl,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: false,
        });

        let oal = |key: &str, start: &str| ClassInfo {
            primary_key: key.into(),
            subject: "OAL PROJECT".into(),
            location: "ONLINE".into(),
            start_time: start.into(),
            end_time: start.into(),
            class_type_id: CLASS_TYPE_OAL,
            ..Default::default()
        };
        map_oal_classes(
            &[
                oal("oal-1", "2026-12-01T09:00:00"),
                oal("ipl-1", "2026-12-01T10:00:00"),
                ClassInfo {
                    primary_key: "oal-bad".into(),
                    start_time: String::new(),
                    ..Default::default()
                },
            ],
            &mut view,
        );

        assert_eq!(view.classes.len(), 2, "existing key is not duplicated");
        let added = &view.classes[1];
        assert_eq!(added.key, "oal-1");
        assert_eq!(added.kind, ClassKind::Oal);
        assert_eq!(added.kind.tag(), None);

        // The schedule read may arrive after OAL and repeat the same key; the
        // board still keeps a single copy.
        map_schedule(&[oal("oal-1", "2026-12-01T09:00:00")], &mut view);
        assert_eq!(view.classes.len(), 2);
    }

    #[test]
    fn nameless_card_keeps_the_previous_identity_without_a_global_notice() {
        let mut view = ViewData::live();
        view.student.name = "Earlier Student".to_owned();
        map_card(&CardInfo::default(), &mut view);
        assert_eq!(view.student.name, "Earlier Student");
        assert!(
            view.notices.is_empty(),
            "a nameless card is a state-layer signal, not a global notice"
        );

        let mut blank = ViewData::live();
        map_card(&CardInfo::default(), &mut blank);
        assert!(blank.student.name.is_empty());
        assert!(blank.notices.is_empty());
    }
}
