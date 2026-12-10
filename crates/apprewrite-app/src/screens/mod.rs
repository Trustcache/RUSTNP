//! Screen modules and dispatch.

mod attendance;
mod balance;
mod dance;
mod diagnostics;
mod ecard;
mod exams;
mod home;
mod login;
mod mc;
mod modules;
mod more;
mod notifications;
mod settings;
mod timetable;

pub use timetable::timetable_bar_colors;

use egui::Ui;

/// Attendance colour bands shared by every attendance surface (module list,
/// module detail, and the attendance screen): green from 80%, the theme colour
/// in the 70–79% band, and red below the 70% grade cap.
pub(crate) fn attendance_accent(percentage: f64) -> egui::Color32 {
    use apprewrite_theme as theme;
    if percentage >= 80.0 {
        theme::success()
    } else if percentage >= apprewrite_api::model::ATTENDANCE_CAP_PERCENT {
        theme::accent()
    } else {
        theme::danger()
    }
}

use crate::widgets;
use apprewrite_api::Screen;
use apprewrite_service::state::AppState;

/// Render the default body for the current screen. Returns a navigation
/// request; the override registry is responsible for applying it exactly once.
pub(crate) fn default_ui(
    ui: &mut Ui,
    state: &mut AppState,
    barcode: &mut widgets::BarcodeCache,
) -> Option<Screen> {
    match state.screen().clone() {
        Screen::Login => login::ui(ui, state),
        Screen::Home => home::ui(ui, state, barcode),
        Screen::Timetable => timetable::ui(ui, state),
        Screen::Modules => modules::ui(ui, state),
        Screen::ModuleClasses(id) => modules::classes(ui, state, &id),
        Screen::Attendance => attendance::ui(ui, state),
        Screen::ECard => ecard::ui(ui, state, barcode),
        Screen::Notifications => notifications::ui(ui, state),
        Screen::NotificationDetail(id) => notifications::detail(ui, state, id),
        Screen::Exams => exams::ui(ui, state),
        Screen::Balance => balance::ui(ui, state),
        Screen::McList => mc::list(ui, state),
        Screen::McDetail => mc::detail(ui, state),
        Screen::McSubmit => mc::submit(ui, state),
        Screen::More => more::ui(ui, state, barcode),
        Screen::Settings => settings::ui(ui, state),
        Screen::Diagnostics => diagnostics::ui(ui, state),
    }
}

pub fn unread_count(state: &AppState) -> usize {
    state
        .view()
        .notifications
        .iter()
        .filter(|notification| {
            !notification.opened
                && !notification.acknowledged
                && !state.is_notification_acknowledged(notification.id)
        })
        .count()
}

/// Mandatory/security items keep their own action-required styling; this is
/// separate from the unread badge count.
pub fn action_required_count(state: &AppState) -> usize {
    state
        .view()
        .notifications
        .iter()
        .filter(|notification| {
            notification.mandatory
                && !notification.acknowledged
                && !state.is_notification_acknowledged(notification.id)
        })
        .count()
}

/// Open the QR scanner from the bottom navigation. The Attendance screen owns
/// the scanned token, so it becomes the active screen before the camera opens.
pub fn scan_attendance(state: &mut AppState) {
    state.navigate(Screen::Attendance);
    attendance::launch_scanner(state);
}

/// Shared status strip. Only real notices are shown; the old live-mode pill
/// duplicated what every screen already is. Diagnostic notices are hidden
/// unless the persisted Settings toggle is on.
pub fn banner(ui: &mut Ui, state: &AppState) {
    for note in visible_notices(state) {
        widgets::notice(ui, note);
    }
}

/// Notice lines that the current diagnostic preference allows. Kept separate
/// from rendering so the visibility rule has a direct test.
pub fn visible_notices(state: &AppState) -> Vec<&str> {
    if !state.show_diagnostics() {
        return Vec::new();
    }
    state
        .view()
        .notices
        .iter()
        .map(String::as_str)
        .filter(|note| !is_redundant_notice(note))
        .collect()
}

/// Bottom diagnostic status line for normal screens. Diagnostics off means the
/// routine "OK"/"returned 0" chatter is not rendered; `state.log()` and the
/// Diagnostics screen keep the complete record, and `error_banner` still
/// surfaces real errors.
pub fn status(ui: &mut Ui, state: &AppState) {
    if let Some(text) = visible_status(state) {
        widgets::status(ui, text);
    }
}

pub fn visible_status(state: &AppState) -> Option<&str> {
    state.show_diagnostics().then_some(state.status())
}

fn is_redundant_notice(note: &str) -> bool {
    note.starts_with("Live eCard: photo bytes")
}

/// Honest empty-state copy that distinguishes "not loaded" from "nothing there"
/// without telling the user about a refresh control that no longer exists.
pub fn empty_hint(source: &apprewrite_api::view::DataView, what: &str) -> String {
    match source {
        apprewrite_api::view::DataView::Live => format!("No live {what} available yet."),
        apprewrite_api::view::DataView::Empty => format!("No {what} available."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Isolate state tests from the developer's persisted desktop profile so
    /// preferences written by one test can never change another test's launch.
    fn fresh_state(tag: &str) -> AppState {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-screens-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        AppState::new(Some(dir))
    }

    #[test]
    fn attendance_colour_bands_are_standardised() {
        use apprewrite_theme as theme;

        assert_eq!(attendance_accent(100.0), theme::success());
        assert_eq!(attendance_accent(80.0), theme::success());
        assert_eq!(attendance_accent(79.9), theme::accent());
        assert_eq!(attendance_accent(70.0), theme::accent());
        assert_eq!(attendance_accent(69.9), theme::danger());
    }

    #[test]
    fn diagnostic_preference_controls_notices_and_status() {
        let mut state = fresh_state("diagnostics");
        state.seed_notice("server returned 0 classes");
        assert!(visible_notices(&state).is_empty());
        assert!(visible_status(&state).is_none());
        state.set_show_diagnostics(true);
        assert_eq!(visible_notices(&state), vec!["server returned 0 classes"]);
        assert_eq!(visible_status(&state), Some(state.status()));
    }

    #[test]
    fn unread_count_uses_opened_and_acknowledged_state() {
        use apprewrite_api::model::{NotifKind, UiNotification};

        fn notification(
            id: i64,
            opened: bool,
            acknowledged: bool,
            mandatory: bool,
        ) -> UiNotification {
            UiNotification {
                id,
                title: format!("Notice {id}"),
                body: String::new(),
                kind: NotifKind::Notification,
                date: "2026-11-25".to_owned(),
                mandatory,
                opened,
                acknowledged,
                poll: None,
            }
        }

        let mut state = fresh_state("unread");
        state.seed_notifications(vec![
            notification(1, false, false, false),
            notification(2, true, false, false),
            notification(3, false, true, false),
            notification(4, false, false, true),
        ]);
        assert_eq!(unread_count(&state), 2, "unopened and unacknowledged");
        assert_eq!(action_required_count(&state), 1);

        // A local acknowledgement removes it from both counts immediately.
        state.acknowledge_notification(4);
        assert_eq!(unread_count(&state), 1);
        assert_eq!(action_required_count(&state), 0);
    }
}
