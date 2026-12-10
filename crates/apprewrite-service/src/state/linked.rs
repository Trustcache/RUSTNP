//! Single-account build: these helpers are no-ops that keep the rest of the
//! state machine unchanged.

use apprewrite_api::model::UiClass;
use apprewrite_core::model::ClassInfo;

use crate::live::Reply;

use super::AppState;

#[derive(Default)]
pub(super) struct LinkedState {
    pub(super) active_schedule: Option<Vec<UiClass>>,
}

impl LinkedState {
    pub(super) fn invalidate_shared(&self) {}

    pub(super) fn reset_view(&mut self) {
        self.active_schedule = None;
    }

    pub(super) fn remember_scan(&mut self, _token: &str) {}

    pub(super) fn forget_scan(&mut self) {}

    pub(super) fn owns(&self, _id: u64) -> bool {
        false
    }

    pub(super) fn owns_webview(&self) -> bool {
        false
    }

    pub(super) fn close_view(&mut self) -> bool {
        false
    }

    pub(super) fn busy(&self) -> bool {
        false
    }
}

impl AppState {
    pub(super) fn start_linked_check_ins(&mut self, _class: &ClassInfo) {}

    pub(super) fn apply_linked_reply(&mut self, _reply: Reply) {}

    pub(super) fn poll_linked(&mut self) {}

    pub(super) fn abort_linked_refresh(&mut self) {}

    pub(super) fn sync_account_saved_timetables(&mut self) {}

    pub(super) fn save_active_schedule_cache(&mut self) {}

    pub(super) fn put_back_jar(&mut self, _restore: &crate::accounts::JarRestore) {}

    pub(super) fn remember_active_schedule(&mut self, _rows: &[ClassInfo]) {}
}
