//! UI-facing view models. These are deliberately independent of the server JSON
//! shape: live data is normalised from core DTOs before rendering.

use std::collections::HashSet;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClassKind {
    Ipl,
    Oal,
    CommonTest,
    Exam,
    /// A class the student added by hand. It exists only in the app.
    Custom,
}

/// One timetable occurrence: a server key alone is shared by a module's
/// lessons and its CT/exam, so the time and date are part of the identity.
pub type BoardSlot = (String, NaiveDate, String, String);

impl ClassKind {
    /// Compact tag rendered beside a class; IPL and OAL are internal delivery
    /// types with no tag. Colours and ordering stay keyed off the kind.
    pub fn tag(self) -> Option<&'static str> {
        match self {
            Self::Ipl | Self::Oal => None,
            Self::CommonTest => Some("CT"),
            Self::Exam => Some("Exam"),
            Self::Custom => Some("Custom"),
        }
    }
}

/// One teacher shown under a live class's title. The email is display-only:
/// it is copied locally and never logged or sent to any other service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassTeacher {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiClass {
    pub key: String,
    pub date: NaiveDate,
    pub subject: String,
    pub location: String,
    pub start: String,
    pub end: String,
    pub kind: ClassKind,
    pub seat: String,
    pub module_id: String,
    /// User-added classes repeat every week on the same weekday until deleted.
    /// Old persisted/imported rows default to a one-off class.
    #[serde(default)]
    pub repeat_weekly: bool,
}

impl UiClass {
    pub fn board_slot(&self) -> BoardSlot {
        (
            self.key.clone(),
            self.date,
            self.start.clone(),
            self.end.clone(),
        )
    }

    /// A renderable class needs a subject and strict `HH:MM` times. Saved and
    /// imported rows are checked here so every consumer shares one rule.
    pub fn is_valid(&self) -> bool {
        !self.subject.trim().is_empty()
            && clock_minutes(&self.start).is_some()
            && clock_minutes(&self.end).is_some()
    }
}

/// Unified CT & Exam rows for the Timetable panel's single `CT & Exam` tab.
/// `ct_released`/`exam_released` are kept beside the rows so the panel can
/// explain missing schedules without consulting the raw server DTO again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimetableTests {
    pub tests: Vec<UiClass>,
    pub ct_released: bool,
    pub exam_released: bool,
    /// Source lists had no rows. Kept separately from the merged list so a
    /// board duplicate cannot make a populated schedule look unreleased.
    pub ct_list_had_rows: bool,
    pub exam_list_had_rows: bool,
}

impl TimetableTests {
    /// True when there is nothing to render after duplicate suppression.
    pub fn is_empty(&self) -> bool {
        self.tests.is_empty()
    }

    /// Keep a class in exactly one place: the main week board wins and the
    /// matching panel row is removed. Compare the whole occurrence, not just
    /// the server key: a module's lesson and its CT share the key but are
    /// different rows on different dates.
    pub fn remove_board_duplicates(&mut self, board: &HashSet<BoardSlot>) {
        self.tests
            .retain(|class| !board.contains(&class.board_slot()));
    }

    /// Inline release notes for a source whose schedule has no rows yet. A
    /// released empty source needs no note; the shared empty state covers it.
    pub fn unreleased(&self) -> Vec<&'static str> {
        let mut notes = Vec::new();
        if !self.ct_released && !self.ct_list_had_rows {
            notes.push("CT schedule not released yet.");
        }
        if !self.exam_released && !self.exam_list_had_rows {
            notes.push("Exam schedule not released yet.");
        }
        notes
    }
}

/// Monday of the week containing `date`.
pub fn monday_of(date: NaiveDate) -> NaiveDate {
    date - chrono::Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// The occurrence of a recurring class in the week containing `date`.
pub fn weekly_occurrence(anchor: NaiveDate, date: NaiveDate) -> NaiveDate {
    monday_of(date) + chrono::Duration::days(i64::from(anchor.weekday().num_days_from_monday()))
}

/// Whether a class belongs on `date`. Recurring custom classes match the same
/// weekday every week; legacy/imported one-off rows match their exact date.
pub fn class_occurs_on(class: &UiClass, date: NaiveDate) -> bool {
    if class.repeat_weekly {
        class.date.weekday() == date.weekday()
    } else {
        class.date == date
    }
}

/// Clone a class onto `date` when it occurs there, preserving its time and
/// details. Recurring rows are projected; one-off rows keep their anchor date.
pub fn class_on_date(class: &UiClass, date: NaiveDate) -> Option<UiClass> {
    if !class_occurs_on(class, date) {
        return None;
    }
    let mut occurrence = class.clone();
    occurrence.date = date;
    Some(occurrence)
}

/// English weekday name used by the recurring-class detail copy.
pub fn weekday_name(date: NaiveDate) -> &'static str {
    match date.weekday() {
        chrono::Weekday::Mon => "Monday",
        chrono::Weekday::Tue => "Tuesday",
        chrono::Weekday::Wed => "Wednesday",
        chrono::Weekday::Thu => "Thursday",
        chrono::Weekday::Fri => "Friday",
        chrono::Weekday::Sat => "Saturday",
        chrono::Weekday::Sun => "Sunday",
    }
}

/// Minutes since midnight for a strict `HH:MM` clock value. Used for sorting,
/// for user-entered times and for rejecting malformed persisted rows.
pub fn clock_minutes(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
        || !bytes[4].is_ascii_digit()
    {
        return None;
    }
    let hours = u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0');
    let minutes = u32::from(bytes[3] - b'0') * 10 + u32::from(bytes[4] - b'0');
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(hours * 60 + minutes)
}

/// Another student's timetable saved from an import. It is read-only in the UI
/// and kept separate from `custom_classes`, so viewing a saved person never
/// changes the student's own timetable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTimetable {
    pub id: String,
    pub owner: String,
    pub classes: Vec<UiClass>,
    pub saved_at: String,
}

/// Persisted appearance preference. `System` follows the OS-reported theme;
/// the palettes themselves live in `theme`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        *Self::ALL.get(index).unwrap_or(&Self::System)
    }
}

/// Persisted sign-in WebView renderer. `Auto` starts on the default hardware
/// path and falls back to software when the device paints the page black or
/// stalls; the verdict is cached on the device per WebView build.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebViewRendering {
    #[default]
    Auto,
    Hardware,
    Software,
}

impl WebViewRendering {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Hardware, Self::Software];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Hardware => "Hardware",
            Self::Software => "Software",
        }
    }

    /// Value of the `render_mode` intent extra read by `SsoActivity`.
    pub fn as_extra(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Auto => 0,
            Self::Hardware => 1,
            Self::Software => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        *Self::ALL.get(index).unwrap_or(&Self::Auto)
    }
}

/// A block number is one to three ASCII digits (`Blk 37`).
pub fn valid_block(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty() && text.len() <= 3 && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// A unit is strict `NN-NN` (`04-02`); both halves are two digits.
pub fn valid_unit(text: &str) -> bool {
    let bytes = text.trim().as_bytes();
    bytes.len() == 5
        && bytes[2] == b'-'
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
}

/// Split a class location into the two display lines used by the timetable:
/// `("BLK 37", "# 04-02")`. Locations from the live schedule and from the
/// add-class form share this parser; an unrecognised value returns `None` so
/// the caller can fall back to the raw text instead of inventing a block.
pub fn location_parts(location: &str) -> Option<(String, String)> {
    let trimmed = location.trim();
    let (block_part, unit_part) = trimmed.split_once('#')?;
    let block = block_part.trim();
    let block_digits: String = block
        .strip_prefix("BLK")
        .or_else(|| block.strip_prefix("Blk"))
        .or_else(|| block.strip_prefix("blk"))
        .unwrap_or(block)
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if !valid_block(&block_digits) {
        return None;
    }
    let unit = unit_part
        .trim()
        .trim_start_matches(',')
        .split_whitespace()
        .next()?
        .trim_end_matches(',');
    if !valid_unit(unit) {
        return None;
    }
    Some((format!("BLK {block_digits}"), format!("# {unit}")))
}

/// How long a weekly class keeps matching after the date it was added: about
/// one semester, so an old repeating entry cannot link lessons indefinitely.
pub const WEEKLY_MATCH_WEEKS: i64 = 20;

/// Whether `candidate` (a class on another timetable) is the same lesson as
/// the scanned `class`: same subject, same block and unit, same start time,
/// on the same date. A weekly class also matches on its weekday from the date
/// it was added, for up to [`WEEKLY_MATCH_WEEKS`] weeks. A location without a
/// recognisable block and unit never matches, so two classes in unrelated
/// rooms are never linked.
pub fn same_lesson(class: &UiClass, candidate: &UiClass) -> bool {
    if !class
        .subject
        .trim()
        .eq_ignore_ascii_case(candidate.subject.trim())
    {
        return false;
    }
    let (Some(room), Some(other)) = (
        location_parts(&class.location),
        location_parts(&candidate.location),
    ) else {
        return false;
    };
    if room != other || class.start.trim() != candidate.start.trim() {
        return false;
    }
    candidate.date == class.date
        || (candidate.repeat_weekly
            && candidate.date <= class.date
            && class.date - candidate.date <= chrono::Duration::weeks(WEEKLY_MATCH_WEEKS)
            && candidate.date.weekday() == class.date.weekday())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_values_are_strict_hh_mm() {
        assert_eq!(clock_minutes("00:00"), Some(0));
        assert_eq!(clock_minutes("09:05"), Some(545));
        assert_eq!(clock_minutes("23:59"), Some(1439));
        assert_eq!(clock_minutes("9:00"), None);
        assert_eq!(clock_minutes("24:00"), None);
        assert_eq!(clock_minutes("12:60"), None);
        assert_eq!(clock_minutes("12-00"), None);
        assert_eq!(clock_minutes(""), None);
    }

    #[test]
    fn block_and_unit_validation_is_strict() {
        assert!(valid_block("1"));
        assert!(valid_block("37"));
        assert!(valid_block("001"));
        assert!(!valid_block(""));
        assert!(!valid_block("1234"));
        assert!(!valid_block("3a"));
        assert!(valid_unit("02-05"));
        assert!(valid_unit("37-04"));
        assert!(!valid_unit("2-05"));
        assert!(!valid_unit("02-5"));
        assert!(!valid_unit("02/05"));
        assert!(!valid_unit("02-0a"));
    }

    #[test]
    fn locations_split_into_block_and_unit_display_lines() {
        assert_eq!(
            location_parts("BLK 37 # 04-02"),
            Some(("BLK 37".to_owned(), "# 04-02".to_owned()))
        );
        assert_eq!(
            location_parts("blk 5 #37-04"),
            Some(("BLK 5".to_owned(), "# 37-04".to_owned()))
        );
        assert_eq!(
            location_parts("BLK 37, # 04-02"),
            Some(("BLK 37".to_owned(), "# 04-02".to_owned()))
        );
        assert_eq!(location_parts("BLK 37"), None);
        assert_eq!(location_parts("Room 2 # 04-02"), None);
        assert_eq!(location_parts("BLK 37 # 4-2"), None);
        assert_eq!(location_parts(""), None);
    }

    fn lesson(date: (i32, u32, u32), subject: &str, location: &str) -> UiClass {
        UiClass {
            key: "k".to_owned(),
            date: NaiveDate::from_ymd_opt(date.0, date.1, date.2).unwrap(),
            subject: subject.to_owned(),
            location: location.to_owned(),
            start: "09:00".to_owned(),
            end: "11:00".to_owned(),
            kind: ClassKind::Ipl,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: false,
        }
    }

    #[test]
    fn same_lesson_needs_subject_block_unit_and_time() {
        let scanned = lesson((2026, 12, 1), "Cyber Ops", "BLK 37 # 04-02");
        let other = lesson((2026, 12, 1), "CYBER OPS ", "blk 37 #04-02");
        assert!(same_lesson(&scanned, &other));

        let wrong_unit = lesson((2026, 12, 1), "Cyber Ops", "BLK 37 # 04-03");
        assert!(
            !same_lesson(&scanned, &wrong_unit),
            "same block, other unit"
        );
        let wrong_block = lesson((2026, 12, 1), "Cyber Ops", "BLK 38 # 04-02");
        assert!(!same_lesson(&scanned, &wrong_block));
        let wrong_subject = lesson((2026, 12, 1), "Networks", "BLK 37 # 04-02");
        assert!(!same_lesson(&scanned, &wrong_subject));
        let unparsed = lesson((2026, 12, 1), "Cyber Ops", "Lecture Theatre");
        assert!(!same_lesson(&unparsed, &unparsed), "no block/unit, no link");
        let mut later = other.clone();
        later.start = "10:00".to_owned();
        assert!(!same_lesson(&scanned, &later));
        let other_day = lesson((2026, 12, 2), "Cyber Ops", "BLK 37 # 04-02");
        assert!(!same_lesson(&scanned, &other_day));
    }

    #[test]
    fn weekly_classes_match_on_their_weekday() {
        // 2026-12-01 is a Tuesday; the weekly class was added a week earlier.
        let scanned = lesson((2026, 12, 1), "Cyber Ops", "BLK 37 # 04-02");
        let mut weekly = lesson((2026, 11, 24), "Cyber Ops", "BLK 37 # 04-02");
        assert!(
            !same_lesson(&scanned, &weekly),
            "one-off classes need the date"
        );
        weekly.repeat_weekly = true;
        assert!(same_lesson(&scanned, &weekly));
        weekly.date = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        assert!(!same_lesson(&scanned, &weekly), "a different weekday");
        weekly.date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        assert!(!same_lesson(&scanned, &weekly), "not before it was added");
    }

    #[test]
    fn weekly_classes_stop_matching_after_a_semester() {
        let scanned = lesson((2026, 12, 1), "Cyber Ops", "BLK 37 # 04-02");
        let mut weekly = lesson((2026, 12, 1), "Cyber Ops", "BLK 37 # 04-02");
        weekly.repeat_weekly = true;
        weekly.date = scanned.date - chrono::Duration::weeks(WEEKLY_MATCH_WEEKS);
        assert!(
            same_lesson(&scanned, &weekly),
            "the last week still matches"
        );
        weekly.date = scanned.date - chrono::Duration::weeks(WEEKLY_MATCH_WEEKS + 1);
        assert!(!same_lesson(&scanned, &weekly), "too old to link");
    }

    #[test]
    fn class_validity_requires_a_subject_and_clock_times() {
        let mut class = UiClass {
            key: "custom-1".to_owned(),
            date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            subject: "Industrial Automation".to_owned(),
            location: String::new(),
            start: "09:00".to_owned(),
            end: "10:00".to_owned(),
            kind: ClassKind::Custom,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: false,
        };
        assert!(class.is_valid());
        class.subject = "   ".to_owned();
        assert!(!class.is_valid());
        class.subject = "Industrial Automation".to_owned();
        class.end = "10".to_owned();
        assert!(!class.is_valid());
    }

    #[test]
    fn skips_use_unmarked_lessons_and_the_projected_70_percent_cap() {
        // 10 attended + 0 absent + 5 unmarked = 15 rows. Four misses leave
        // 11/15 = 73.3%, which is the most that still clears 70%.
        let full = lesson_summary(10, 0, 5).unwrap();
        assert_eq!((full.attended, full.absent, full.unmarked), (10, 0, 5));
        assert_eq!(full.total, 15);
        assert_eq!(full.skips, 4);
        assert!((full.projected_percent() - 73.333_333).abs() < 1e-6);

        // One counted absence reduces the skip budget by exactly one.
        let one_absent = lesson_summary(9, 1, 5).unwrap();
        assert_eq!(one_absent.skips, 3);
        assert_eq!(one_absent.skip_allowance(), 4);
        assert_eq!(one_absent.skips_used(), 1);
        assert!((one_absent.projected_percent() - 73.333_333).abs() < 1e-6);

        // The full budget is independent of how many lessons are unmarked;
        // only unmarked lessons can still be spent, so the two together can be
        // smaller than the allowance.
        let used_only = lesson_summary(14, 1, 0).unwrap();
        assert_eq!(used_only.skip_allowance(), 4);
        assert_eq!(used_only.skips_used(), 1);
        assert_eq!(used_only.skips, 0);

        // Below the cap every skip is spent, and the used count is clamped.
        let below_cap = lesson_summary(5, 5, 0).unwrap();
        assert_eq!(below_cap.skip_allowance(), 3);
        assert_eq!(below_cap.skips_used(), 3);
        assert_eq!(below_cap.skips, 0);

        // 100% and 93.3% with no scheduled unmarked rows invent no future
        // classes: there is nothing left to skip.
        assert_eq!(lesson_summary(15, 0, 0).unwrap().skips, 0);
        assert_eq!(lesson_summary(14, 1, 0).unwrap().skips, 0);

        // Exactly 70% is still at the cap and has no spare skip.
        let at_cap = lesson_summary(7, 3, 0).unwrap();
        assert_eq!(at_cap.skips, 0);
        assert!((at_cap.projected_percent() - 70.0).abs() < 1e-9);

        // A module with no rows is unknown, not 0% or a full skip budget.
        assert!(lesson_summary(0, 0, 0).is_none());
    }

    #[test]
    fn attendance_tone_is_green_yellow_or_red_with_an_unknown_empty_state() {
        let green = lesson_summary(10, 0, 5).unwrap();
        assert_eq!(attendance_tone(93.3, Some(green)), AttendanceTone::Green);

        let no_skips = lesson_summary(14, 1, 0).unwrap();
        assert_eq!(
            attendance_tone(93.3, Some(no_skips)),
            AttendanceTone::Yellow
        );
        let at_cap = lesson_summary(7, 3, 0).unwrap();
        assert_eq!(
            attendance_tone(ATTENDANCE_CAP_PERCENT, Some(at_cap)),
            AttendanceTone::Yellow
        );
        assert_eq!(attendance_tone(69.9, Some(at_cap)), AttendanceTone::Red);
        assert_eq!(attendance_tone(0.0, None), AttendanceTone::Unknown);
    }

    #[test]
    fn rows_classify_attended_absent_and_unmarked_for_projection() {
        assert_eq!(
            attendance_row_kind(apprewrite_core::model::ATTENDANCE_PRESENT, "Present"),
            AttendanceRowKind::Attended
        );
        assert_eq!(
            attendance_row_kind(
                apprewrite_core::model::ATTENDANCE_ABSENT_LATE,
                "Absent (Late)"
            ),
            AttendanceRowKind::Absent
        );
        assert_eq!(
            attendance_row_kind(apprewrite_core::model::ATTENDANCE_ABSENT, "Absent"),
            AttendanceRowKind::Absent
        );
        assert_eq!(
            attendance_row_kind(apprewrite_core::model::ATTENDANCE_UNMARKED, "Unmarked"),
            AttendanceRowKind::Unmarked
        );
        assert_eq!(
            attendance_row_kind(0, "Not marked yet"),
            AttendanceRowKind::Unmarked
        );
    }

    #[test]
    fn late_status_and_remark_id_prefer_class_details() {
        assert!(is_late_attendance(
            apprewrite_core::model::ATTENDANCE_ABSENT_LATE,
            "Absent (Late)"
        ));
        assert!(is_late_attendance(
            apprewrite_core::model::ATTENDANCE_ABSENT_LATE,
            ""
        ));
        assert!(is_late_attendance(0, "  LATE  "));
        assert!(!is_late_attendance(0, "Absent"));
        assert!(is_late_attendance(0, "Late (approved)"));

        assert_eq!(
            attendance_remark_id("class-attendance-id", "scanned-fallback"),
            "class-attendance-id"
        );
        assert_eq!(
            attendance_remark_id("  ", "scanned-fallback"),
            "scanned-fallback"
        );
    }

    #[test]
    fn only_public_class_kinds_render_a_tag() {
        assert_eq!(ClassKind::Ipl.tag(), None);
        assert_eq!(ClassKind::Oal.tag(), None);
        assert_eq!(ClassKind::CommonTest.tag(), Some("CT"));
        assert_eq!(ClassKind::Exam.tag(), Some("Exam"));
        assert_eq!(ClassKind::Custom.tag(), Some("Custom"));
    }

    #[test]
    fn legacy_class_json_defaults_to_one_off() {
        let class: UiClass = serde_json::from_value(serde_json::json!({
            "key": "custom-1",
            "date": "2026-12-01",
            "subject": "Industrial Automation",
            "location": "",
            "start": "09:00",
            "end": "10:00",
            "kind": "Custom",
            "seat": "",
            "module_id": ""
        }))
        .unwrap();
        assert!(!class.repeat_weekly);
    }

    #[test]
    fn oal_only_module_moves_to_the_bottom() {
        let modules = vec![
            module("IPL", true, false),
            module("OAL", false, true),
            module("IPL+OAL", true, true),
        ];
        assert_eq!(
            module_ids(&order_modules(modules)),
            ["IPL", "IPL+OAL", "OAL"]
        );
    }

    #[test]
    fn ipl_rows_keep_their_default_relative_order() {
        // IPL-only and IPL+OAL rows are both kept in the core/server order.
        let modules = vec![
            module("IPL+OAL first", true, true),
            module("IPL-only second", true, false),
            module("IPL+OAL third", true, true),
            module("IPL-only fourth", true, false),
        ];
        assert_eq!(
            module_ids(&order_modules(modules)),
            [
                "IPL+OAL first",
                "IPL-only second",
                "IPL+OAL third",
                "IPL-only fourth",
            ]
        );
    }

    #[test]
    fn oal_only_rows_keep_their_relative_order_among_themselves() {
        let modules = vec![
            module("OAL first", false, true),
            module("IPL", true, false),
            module("OAL second", false, true),
            module("IPL+OAL", true, true),
        ];
        assert_eq!(
            module_ids(&order_modules(modules)),
            ["IPL", "IPL+OAL", "OAL first", "OAL second"]
        );
    }

    #[test]
    fn modules_without_delivery_tags_keep_their_position() {
        let modules = vec![
            module("untagged first", false, false),
            module("OAL", false, true),
            module("untagged second", false, false),
        ];
        assert_eq!(
            module_ids(&order_modules(modules)),
            ["untagged first", "untagged second", "OAL"]
        );
    }

    #[test]
    fn empty_and_single_module_lists_are_unchanged() {
        assert!(order_modules(Vec::new()).is_empty());
        assert_eq!(
            module_ids(&order_modules(vec![module("only", false, true)])),
            ["only"]
        );
    }

    fn module(id: &str, has_ipl: bool, has_oal: bool) -> UiModule {
        UiModule {
            id: id.to_owned(),
            code: id.to_owned(),
            name: id.to_owned(),
            attendance_rate: 100.0,
            has_ipl,
            has_oal,
            examinable: true,
        }
    }

    fn module_ids(modules: &[UiModule]) -> Vec<&str> {
        modules.iter().map(|module| module.id.as_str()).collect()
    }
}

#[derive(Debug, Clone)]
pub struct UiModule {
    pub id: String,
    pub code: String,
    pub name: String,
    /// Percentage (0–100) for display; core reports the 0–1 fraction.
    pub attendance_rate: f64,
    pub has_ipl: bool,
    pub has_oal: bool,
    pub examinable: bool,
}

/// Order the Modules list. A module delivered only through OAL sinks to the
/// bottom; IPL rows (with or without OAL) keep the core/server order captured
/// by `view::map_modules`. The original index is part of the key so the result
/// does not depend on `sort_by_key`'s stability alone.
pub fn order_modules(modules: Vec<UiModule>) -> Vec<UiModule> {
    let mut modules: Vec<(usize, UiModule)> = modules.into_iter().enumerate().collect();
    modules.sort_by_key(|(index, module)| (module.has_oal && !module.has_ipl, *index));
    modules.into_iter().map(|(_, module)| module).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiAttendanceClass {
    pub key: String,
    pub description: String,
    pub date: NaiveDate,
    pub start: String,
    pub end: String,
    pub status: String,
    pub status_id: i64,
    pub marked_on: String,
    pub changed: bool,
}

/// The 70% attendance cap used by NPGo's grade rules.
pub const ATTENDANCE_CAP_PERCENT: f64 = 70.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AttendanceTone {
    /// No lesson rows were returned, so attendance cannot be projected.
    #[default]
    Unknown,
    Green,
    Yellow,
    Red,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttendanceRowKind {
    /// A scheduled row that does not carry a final attendance status yet.
    #[default]
    Unmarked,
    Attended,
    Absent,
}

/// Classify one module-attendance row. Status ids are authoritative; labels are
/// used only for rows whose id is missing or unknown on this deployment.
pub fn attendance_row_kind(status_id: i64, label: &str) -> AttendanceRowKind {
    match status_id {
        apprewrite_core::model::ATTENDANCE_PRESENT => AttendanceRowKind::Attended,
        // The deployment labels status 3 `Absent (Late)`: it is a late
        // check-in, but it still counts as a miss for the attendance rate.
        apprewrite_core::model::ATTENDANCE_ABSENT
        | apprewrite_core::model::ATTENDANCE_ABSENT_LATE => AttendanceRowKind::Absent,
        apprewrite_core::model::ATTENDANCE_UNMARKED => AttendanceRowKind::Unmarked,
        _ => {
            let label = label.trim().to_ascii_lowercase();
            if label.contains("absent") || label.contains("miss") {
                AttendanceRowKind::Absent
            } else if label.contains("late")
                || label.contains("present")
                || label.contains("attend")
            {
                AttendanceRowKind::Attended
            } else {
                AttendanceRowKind::Unmarked
            }
        }
    }
}

/// Attendance counts for a module, including scheduled rows that have not been
/// marked yet. `skips` is how many of those unmarked rows can still be missed
/// while keeping the projected attendance at or above the 70% cap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LessonSummary {
    pub attended: usize,
    pub absent: usize,
    pub unmarked: usize,
    pub total: usize,
    pub skips: usize,
}

impl LessonSummary {
    /// Projected percentage after using every available skip. The denominator
    /// is the full module list: unmarked rows that are skipped simply do not
    /// become attended absences.
    pub fn projected_percent(self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        (self.total.saturating_sub(self.absent + self.skips)) as f64 / self.total as f64 * 100.0
    }

    /// The whole skip allowance for the module: the number of lessons that can
    /// be missed across the full module while staying at the 70% cap, before
    /// any of them have been used. Unmarked rows do not change it.
    pub fn skip_allowance(self) -> usize {
        ((0.30 * self.total as f64) + 1e-9).floor().max(0.0) as usize
    }

    /// Absences already spent from that allowance. A student below the cap has
    /// used the whole allowance, not more of it.
    pub fn skips_used(self) -> usize {
        self.absent.min(self.skip_allowance())
    }
}

/// Build the summary counts from classified lesson rows. `None` means the
/// server returned no rows; callers must show an unknown state instead of
/// inventing zeroes or future classes.
pub fn lesson_summary(attended: usize, absent: usize, unmarked: usize) -> Option<LessonSummary> {
    let total = attended + absent + unmarked;
    if total == 0 {
        return None;
    }
    // floor(0.30 * total - absent), with a tiny epsilon so exact decimal
    // boundaries do not lose a skip to floating-point representation.
    let budget = (0.30 * total as f64 - absent as f64 + 1e-9).floor();
    let skips = (budget.max(0.0) as usize).min(unmarked);
    Some(LessonSummary {
        attended,
        absent,
        unmarked,
        total,
        skips,
    })
}

/// Colour rule for the attendance ring. The 70% cap is inclusive-safe: only a
/// server percentage below 70 is treated as capped.
pub fn attendance_tone(percentage: f64, lessons: Option<LessonSummary>) -> AttendanceTone {
    let Some(lessons) = lessons else {
        return AttendanceTone::Unknown;
    };
    if percentage < ATTENDANCE_CAP_PERCENT {
        AttendanceTone::Red
    } else if lessons.skips == 0 || percentage <= ATTENDANCE_CAP_PERCENT {
        AttendanceTone::Yellow
    } else {
        AttendanceTone::Green
    }
}

/// A late check-in offers the remark action. The deployment marks it as status
/// 3 (`Absent (Late)`), while some replies use a plain `Late` label.
pub fn is_late_attendance(status_id: i64, status: &str) -> bool {
    status_id == apprewrite_core::model::ATTENDANCE_ABSENT_LATE
        || status.trim().to_ascii_lowercase().contains("late")
}

/// Prefer the real class-details attendance id. The scanned attendance primary
/// key is a fallback only; the scanned QR token is never an attendance id.
pub fn attendance_remark_id<'a>(class_id: &'a str, fallback_id: &'a str) -> &'a str {
    let class_id = class_id.trim();
    if class_id.is_empty() {
        fallback_id.trim()
    } else {
        class_id
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttendanceSummary {
    pub description: String,
    pub date: String,
    pub start: String,
    pub end: String,
    pub location: String,
    pub status: String,
    pub status_id: i64,
    pub student_remark: String,
    pub student_attendance_id: String,
    pub module_id: String,
    /// Server module percentage, already converted to 0–100.
    pub percentage: f64,
    pub lessons: Option<LessonSummary>,
    pub tone: AttendanceTone,
}

impl AttendanceSummary {
    pub fn is_late(&self) -> bool {
        is_late_attendance(self.status_id, &self.status)
    }

    pub fn has_remark(&self) -> bool {
        !self.student_remark.trim().is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiTermPeriod {
    pub label: String,
    pub grade_cap: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifKind {
    Notification,
    QuickPoll,
    ClassNotice,
    System,
    Unknown,
}

impl NotifKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Notification => "Notice",
            Self::QuickPoll => "Quick poll",
            Self::ClassNotice => "Class",
            Self::System => "System",
            Self::Unknown => "Other",
        }
    }
}

#[derive(Debug, Clone)]
pub struct UiPollOption {
    /// Core answer-option id, used when building `QuickPollResponse`.
    pub answer_id: i64,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct UiPollQuestion {
    /// Core question id, used when building a `QuickPollResponse`.
    pub question_id: i64,
    pub question: String,
    pub options: Vec<UiPollOption>,
}

#[derive(Debug, Clone)]
pub struct UiPoll {
    pub questions: Vec<UiPollQuestion>,
}

#[derive(Debug, Clone)]
pub struct UiNotification {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub kind: NotifKind,
    pub date: String,
    pub mandatory: bool,
    pub opened: bool,
    pub acknowledged: bool,
    pub poll: Option<UiPoll>,
}

#[derive(Debug, Clone, Default)]
pub struct UiModuleResult {
    pub code: String,
    pub name: String,
    pub grade: String,
    pub credits: String,
}

#[derive(Debug, Clone, Default)]
pub struct UiExamResult {
    pub career: String,
    pub program: String,
    pub exam_date: String,
    pub curr_gpa: String,
    pub cum_gpa: String,
    pub grad_gpa: String,
    pub credits: String,
    pub semester: String,
    pub modules: Vec<UiModuleResult>,
}

#[derive(Debug, Clone, Default)]
pub struct UiStudent {
    pub id: String,
    pub name: String,
    pub number: String,
    pub course: String,
    pub school: String,
}
