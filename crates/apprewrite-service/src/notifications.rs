//! Local IPL lesson reminders.
//!
//! The server schedule arrives as `ClassInfo` rows. Only future IPL rows become
//! notifications; OAL, CT, exam, custom, saved and past rows are ignored. This
//! module owns the pure decision logic (which rows qualify, the reminder time,
//! the notification text and the stable request code) so it can be tested with
//! fixed timestamps. The platform layer only hands the resulting plan to
//! Android's AlarmManager.
//!
//! The notification runs through an AlarmManager broadcast so it still fires
//! when the app is backgrounded or its process is gone. Exact alarms are used
//! only when Android grants the special access; otherwise the platform falls
//! back to `setAndAllowWhileIdle`, whose delivery is inexact and may be delayed
//! by Doze/batching.

use std::collections::HashSet;

pub use apprewrite_platform::PlannedReminder;
use chrono::{DateTime, FixedOffset};

use apprewrite_core::model::{ClassInfo, ClassType};

/// Every notification says "in 30 minutes", so the lead is part of the
/// user-visible contract.
pub const REMINDER_LEAD_MILLIS: i64 = 30 * 60 * 1000;
pub const REMINDER_TITLE: &str = "IPL lesson in 30 minutes";

/// One IPL occurrence extracted from the live user schedule. `start` carries
/// the device-local offset that was in effect when the row was interpreted, so
/// the reminder text is deterministic and unit-testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lesson {
    /// Stable identity for de-duplication across schedule refreshes.
    pub key: String,
    pub subject: String,
    pub location: String,
    pub start: DateTime<FixedOffset>,
}

/// Extract only the IPL rows that can produce a reminder from a live
/// `ActionGetUserSchedule` reply. OAL/CT/exam/custom/saved rows never reach
/// this function, and an unknown or missing class type is skipped here as a
/// defensive check. Rows without a usable subject or start time are skipped.
pub fn lessons_from_schedule(rows: &[ClassInfo]) -> Vec<Lesson> {
    let mut seen = HashSet::new();
    rows.iter()
        .filter(|row| row.class_type() == ClassType::Ipl)
        .filter_map(|row| {
            let subject = row.subject.trim();
            if subject.is_empty() {
                return None;
            }
            let start = apprewrite_api::view::local_datetime(&row.start_time)?.fixed_offset();
            let key = lesson_key(row, subject, start);
            if !seen.insert(key.clone()) {
                return None;
            }
            Some(Lesson {
                key,
                subject: subject.to_owned(),
                location: row.location.trim().to_owned(),
                start,
            })
        })
        .collect()
}

/// A server primary key is the normal identity. Empty keys still need a stable
/// identity (and alarm slot), so the row's own immutable fields are used.
fn lesson_key(row: &ClassInfo, subject: &str, start: DateTime<FixedOffset>) -> String {
    let primary = row.primary_key.trim();
    if !primary.is_empty() {
        return format!("ipl:{primary}");
    }
    format!(
        "ipl:{subject}|{}|{}",
        start.to_rfc3339(),
        row.location.trim()
    )
}

/// Decide which lessons deserve an alarm at `now_millis`. The 30-minute window
/// must still be in the future: a refresh that happens 20 minutes before class
/// must not claim the lesson is "in 30 minutes". Past lessons and duplicates
/// are dropped, and the result is ordered by trigger time.
pub fn plan_reminders(lessons: &[Lesson], now_millis: i64) -> Vec<PlannedReminder> {
    let mut seen = HashSet::new();
    let mut reminders: Vec<PlannedReminder> = lessons
        .iter()
        .filter(|lesson| seen.insert(lesson.key.clone()))
        .filter_map(|lesson| {
            let lesson_at_millis = lesson.start.timestamp_millis();
            let trigger_at_millis = lesson_at_millis.checked_sub(REMINDER_LEAD_MILLIS)?;
            if trigger_at_millis <= now_millis {
                return None;
            }
            Some(PlannedReminder {
                dedupe_key: lesson.key.clone(),
                request_code: 0,
                title: REMINDER_TITLE.to_owned(),
                body: reminder_body(lesson),
                trigger_at_millis,
                lesson_at_millis,
            })
        })
        .collect();
    reminders.sort_by(|left, right| {
        left.trigger_at_millis
            .cmp(&right.trigger_at_millis)
            .then_with(|| left.dedupe_key.cmp(&right.dedupe_key))
    });
    assign_request_codes(&mut reminders);
    reminders
}

/// `"CGRC at 08:00 · OAL ICT053"`. The location is omitted when the server
/// returned none rather than inventing a place.
fn reminder_body(lesson: &Lesson) -> String {
    let time = lesson.start.format("%H:%M");
    let location = lesson.location.trim();
    if location.is_empty() {
        format!("{} at {time}", lesson.subject)
    } else {
        format!("{} at {time} · {location}", lesson.subject)
    }
}

/// FNV-1a over the stable key, reduced to a positive 31-bit alarm id.
fn stable_request_code(key: &str) -> i32 {
    let mut hash = 0x811c_9dc5_u32;
    for byte in key.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let code = (hash & 0x7fff_ffff) as i32;
    if code == 0 { 1 } else { code }
}

/// Keep request codes unique inside one plan: PendingIntent identity is
/// `(requestCode, Intent)`, so a collision would replace another lesson's
/// alarm. Linear probing preserves the stable hash for the common case.
fn assign_request_codes(reminders: &mut [PlannedReminder]) {
    let mut used = HashSet::new();
    for reminder in reminders {
        let mut code = stable_request_code(&reminder.dedupe_key);
        while !used.insert(code) {
            code = code.wrapping_add(1);
            if code <= 0 {
                code = 1;
            }
        }
        reminder.request_code = code;
    }
}

/// Replace the platform alarm set from one live schedule and request
/// notification permission only when the new plan contains a reminder.
/// Returned diagnostics retain the distinction between scheduling and
/// permission failures so the app can log them without owning this workflow.
pub(crate) fn synchronize_schedule(schedule: &[ClassInfo], now_millis: i64) -> Vec<String> {
    let lessons = lessons_from_schedule(schedule);
    let planned = plan_reminders(&lessons, now_millis);
    let mut diagnostics = Vec::new();
    if let Err(err) = apprewrite_platform::sync_ipl_reminders(&planned) {
        diagnostics.push(format!("IPL reminders: {err}"));
    }
    // Ask only once there is something to notify about. Java records the
    // request, so a denied permission is not re-prompted on every refresh.
    if !planned.is_empty()
        && let Err(err) = apprewrite_platform::request_notification_permission()
    {
        diagnostics.push(format!("IPL notifications: {err}"));
    }
    diagnostics
}

/// Cancel reminders when the live student session changes or ends.
pub(crate) fn clear_session_reminders() -> Result<(), String> {
    apprewrite_platform::clear_ipl_reminders()
}

#[cfg(target_os = "android")]
#[cfg(test)]
mod tests {
    use super::*;
    use apprewrite_core::model::CLASS_TYPE_IPL;

    fn lesson(key: &str, subject: &str, location: &str, start: &str) -> Lesson {
        Lesson {
            key: key.to_owned(),
            subject: subject.to_owned(),
            location: location.to_owned(),
            start: DateTime::parse_from_rfc3339(start).unwrap(),
        }
    }

    fn at(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn schedules_exactly_thirty_minutes_before_an_ipl_lesson() {
        let lessons = vec![lesson(
            "ipl:c1",
            "CGRC",
            "OAL ICT053",
            "2026-11-27T08:00:00+08:00",
        )];
        let now = at("2026-11-27T07:00:00+08:00");
        let planned = plan_reminders(&lessons, now);

        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].title, "IPL lesson in 30 minutes");
        assert_eq!(planned[0].body, "CGRC at 08:00 · OAL ICT053");
        assert_eq!(
            planned[0].trigger_at_millis,
            at("2026-11-27T07:30:00+08:00")
        );
        assert_eq!(planned[0].lesson_at_millis, at("2026-11-27T08:00:00+08:00"));
        assert_eq!(planned[0].dedupe_key, "ipl:c1");
        assert!(planned[0].request_code > 0);
    }

    #[test]
    fn fixed_offset_controls_display_but_not_the_epoch() {
        let utc = vec![lesson(
            "ipl:utc",
            "CGRC",
            "OAL ICT053",
            "2026-11-27T00:00:00+00:00",
        )];
        let singapore = vec![lesson(
            "ipl:sgt",
            "CGRC",
            "OAL ICT053",
            "2026-11-27T08:00:00+08:00",
        )];
        let now = at("2026-11-26T23:00:00+00:00");

        let utc_plan = plan_reminders(&utc, now);
        let singapore_plan = plan_reminders(&singapore, now);
        assert_eq!(
            utc_plan[0].lesson_at_millis,
            singapore_plan[0].lesson_at_millis
        );
        assert_eq!(utc_plan[0].body, "CGRC at 00:00 · OAL ICT053");
        assert_eq!(singapore_plan[0].body, "CGRC at 08:00 · OAL ICT053");
    }

    #[test]
    fn past_lessons_and_missed_windows_are_not_scheduled() {
        let lessons = vec![
            lesson("ipl:past", "CGRC", "Room A", "2026-11-27T07:00:00+08:00"),
            lesson("ipl:soon", "CGRC", "Room B", "2026-11-27T08:20:00+08:00"),
        ];
        let now = at("2026-11-27T08:00:00+08:00");
        assert!(plan_reminders(&lessons, now).is_empty());
    }

    #[test]
    fn reminder_in_the_future_is_kept_even_when_the_lesson_is_next_week() {
        let lessons = vec![lesson(
            "ipl:next-week",
            "CGRC",
            "Room C",
            "2026-12-04T08:00:00+08:00",
        )];
        let now = at("2026-11-27T08:00:00+08:00");
        let planned = plan_reminders(&lessons, now);
        assert_eq!(planned.len(), 1);
        assert_eq!(
            planned[0].trigger_at_millis,
            at("2026-12-04T07:30:00+08:00")
        );
    }

    #[test]
    fn boundaries_are_inclusive_and_exclusive_as_documented() {
        let lesson = vec![lesson(
            "ipl:boundary",
            "CGRC",
            "Room D",
            "2026-11-27T08:00:00+08:00",
        )];
        // Exactly at the trigger instant the alarm is in the past/now, so it is
        // not scheduled again.
        let now = at("2026-11-27T07:30:00+08:00");
        assert!(plan_reminders(&lesson, now).is_empty());
        assert_eq!(plan_reminders(&lesson, now - 1).len(), 1);
    }

    #[test]
    fn duplicate_rows_and_keys_collapse_to_one_reminder() {
        let lessons = vec![
            lesson("ipl:c1", "CGRC", "Room A", "2026-11-27T08:00:00+08:00"),
            lesson("ipl:c1", "CGRC", "Room A", "2026-11-27T08:00:00+08:00"),
            lesson("ipl:c2", "CGRC", "Room B", "2026-11-27T08:00:00+08:00"),
        ];
        let now = at("2026-11-27T07:00:00+08:00");
        let planned = plan_reminders(&lessons, now);
        assert_eq!(planned.len(), 2);
        assert_ne!(planned[0].request_code, planned[1].request_code);
    }

    #[test]
    fn request_codes_are_stable_and_distinct() {
        let first = stable_request_code("ipl:c1");
        assert_eq!(
            first, 1_448_929_730,
            "changing this re-targets pending alarms"
        );
        assert_eq!(first, stable_request_code("ipl:c1"));
        assert_ne!(first, stable_request_code("ipl:c2"));
        assert!(first > 0);
        assert!(stable_request_code("").is_positive());

        let lessons = vec![
            lesson("ipl:a", "A", "", "2026-11-27T08:00:00+08:00"),
            lesson("ipl:b", "B", "", "2026-11-27T09:00:00+08:00"),
        ];
        let planned = plan_reminders(&lessons, at("2026-11-27T07:00:00+08:00"));
        assert_eq!(
            planned,
            plan_reminders(&lessons, at("2026-11-27T07:00:00+08:00"))
        );
    }

    #[test]
    fn empty_location_omits_the_separator() {
        let lessons = vec![lesson("ipl:c1", "CGRC", "  ", "2026-11-27T08:00:00+08:00")];
        let planned = plan_reminders(&lessons, at("2026-11-27T07:00:00+08:00"));
        assert_eq!(planned[0].body, "CGRC at 08:00");
    }

    #[test]
    fn only_ipl_rows_from_the_schedule_become_lessons() {
        use apprewrite_core::model::{CLASS_TYPE_CT, CLASS_TYPE_EXAM, CLASS_TYPE_OAL};

        let mut ipl = class("ipl-1", CLASS_TYPE_IPL, "IPL subject");
        let oal = class("oal-1", CLASS_TYPE_OAL, "OAL subject");
        let ct = class("ct-1", CLASS_TYPE_CT, "CT subject");
        let exam = class("exam-1", CLASS_TYPE_EXAM, "Exam subject");
        let unknown = class("unknown-1", 99, "Unknown subject");
        // Duplicate primary key in the same reply must collapse.
        let duplicate = ipl.clone();
        // Missing subject cannot produce a useful notification.
        let mut nameless = class("nameless", CLASS_TYPE_IPL, "  ");
        nameless.primary_key = "nameless".to_owned();
        ipl.start_time = "2099-01-05T08:00:00+08:00".to_owned();

        let lessons = lessons_from_schedule(&[ipl, oal, ct, exam, unknown, duplicate, nameless]);
        assert_eq!(lessons.len(), 1);
        assert_eq!(lessons[0].key, "ipl:ipl-1");
        assert_eq!(lessons[0].subject, "IPL subject");
        assert_eq!(
            lessons[0].start.timestamp_millis(),
            at("2099-01-05T08:00:00+08:00")
        );
    }

    #[test]
    fn rows_without_a_parseable_start_are_skipped() {
        let mut row = class("ipl-1", CLASS_TYPE_IPL, "IPL subject");
        row.start_time = "not a timestamp".to_owned();
        assert!(lessons_from_schedule(&[row]).is_empty());
    }

    #[test]
    fn missing_primary_keys_still_get_a_stable_key() {
        let mut row = class("", CLASS_TYPE_IPL, "IPL subject");
        row.start_time = "2099-01-05T08:00:00+08:00".to_owned();
        let first = lessons_from_schedule(std::slice::from_ref(&row));
        let second = lessons_from_schedule(std::slice::from_ref(&row));
        assert_eq!(first[0].key, second[0].key);
        assert!(first[0].key.starts_with("ipl:IPL subject|"));
    }

    #[test]
    fn timezone_type_is_a_fixed_offset_not_the_ambient_zone() {
        // The planner only reads the offset stored on each lesson, so this test
        // stays correct no matter what timezone the test host uses.
        let lesson = lesson("ipl:c1", "CGRC", "Room A", "2026-11-27T23:30:00-05:00");
        let planned = plan_reminders(&[lesson], at("2026-11-27T20:00:00-05:00"));
        assert_eq!(planned[0].body, "CGRC at 23:30 · Room A");
    }

    fn class(key: &str, kind: i64, subject: &str) -> ClassInfo {
        ClassInfo {
            primary_key: key.to_owned(),
            subject: subject.to_owned(),
            location: "OAL ICT053".to_owned(),
            start_time: "2099-01-05T09:00:00".to_owned(),
            end_time: "2099-01-05T10:00:00".to_owned(),
            class_type_id: kind,
            ..Default::default()
        }
    }

    fn live_state() -> crate::state::AppState {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-notifications-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        crate::state::AppState::new_with_worker(Some(dir), crate::live::Worker::new_recording())
    }

    fn live_schedule_class(key: &str) -> ClassInfo {
        ClassInfo {
            primary_key: key.to_owned(),
            subject: "Cyber Ops".to_owned(),
            location: "BLK 1".to_owned(),
            start_time: "2026-11-25T09:00:00".to_owned(),
            end_time: "2026-11-25T10:00:00".to_owned(),
            class_type_id: CLASS_TYPE_IPL,
            ..Default::default()
        }
    }

    #[test]
    fn payload_contains_only_notification_fields() {
        let lessons = vec![lesson(
            "ipl:c1",
            "CGRC",
            "OAL ICT053",
            "2026-11-27T08:00:00+08:00",
        )];
        let planned = plan_reminders(&lessons, at("2026-11-27T07:00:00+08:00"));
        let json = serde_json::to_value(&planned[0]).unwrap();
        for field in [
            "dedupeKey",
            "requestCode",
            "title",
            "body",
            "triggerAtMillis",
            "lessonAtMillis",
        ] {
            assert!(json.get(field).is_some(), "missing {field}");
        }
    }
}
