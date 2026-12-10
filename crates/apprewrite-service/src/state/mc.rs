use std::sync::Arc;

use apprewrite_api::Screen;

use super::AppState;
use crate::live::{Reply, ReplyPayload, TypedOp, TypedValue};
use crate::mc::{self, *};

#[derive(Default)]
pub struct McState {
    pub tab: McTab,
    pub filters: McFilters,
    pub lists: Option<McLists>,
    pub detail: Option<McDetail>,
    pub options: Option<McFormOptions>,
    pub draft: McDraft,
    pub file: Option<Arc<McFile>>,
    pub error: Option<String>,
    pub submitted: bool,
    pub pick_ticket: Option<i64>,
    /// Bytes fetched from NPGo, waiting for the shell to hand them to the
    /// platform save dialog. Never persisted and never logged.
    pub download: Option<McDownload>,
    /// Ticket for the system save dialog currently in flight.
    pub save_ticket: Option<i64>,
    /// User-facing result of the last save attempt.
    pub download_note: Option<String>,
    uncertain: bool,
    pending: Option<PendingMc>,
    request: Option<u64>,
    writing: bool,
}

impl McState {
    pub fn loading(&self) -> bool {
        self.request.is_some()
    }

    pub fn writing(&self) -> bool {
        self.writing
    }

    pub fn review(&self) -> Option<&PendingMc> {
        self.pending.as_ref()
    }

    /// A create or submit may have reached NPGo without a usable reply. Do not
    /// offer a second write until the student checks the status list.
    pub fn uncertain(&self) -> bool {
        self.uncertain
    }

    /// Hand the fetched bytes to the shell once; they are not retained.
    pub fn take_download(&mut self) -> Option<McDownload> {
        self.download.take()
    }

    pub fn begin_save(&mut self, ticket: i64) {
        self.save_ticket = Some(ticket);
        self.download_note = Some("Waiting for the save location…".into());
    }

    pub fn finish_save(&mut self, ticket: i64, result: apprewrite_platform::McSaveResult) {
        if self.save_ticket != Some(ticket) {
            return;
        }
        self.save_ticket = None;
        self.download_note = match result {
            apprewrite_platform::McSaveResult::Saved => Some("Attachment saved.".into()),
            apprewrite_platform::McSaveResult::Failed => {
                Some("Could not save the attachment.".into())
            }
            apprewrite_platform::McSaveResult::Cancelled => None,
        };
    }

    pub fn fail_save(&mut self, message: String) {
        self.save_ticket = None;
        self.download_note = Some(message);
    }

    /// Drop a late reply and return the request it should not answer.
    pub(super) fn leave(&mut self, current: &Screen, next: &Screen) -> Option<u64> {
        let abandoned = self.request.take();
        self.error = None;
        self.writing = false;
        self.download = None;
        self.download_note = None;
        self.save_ticket = None;
        if *current == Screen::McDetail {
            self.detail = None;
        }
        if *current == Screen::McSubmit {
            self.options = None;
            self.draft = McDraft::default();
            self.file = None;
            self.pending = None;
            self.pick_ticket = None;
            self.uncertain = false;
        }
        if *next == Screen::McSubmit {
            // A new submission starts without the previous success notice.
            self.submitted = false;
        }
        if !matches!(next, Screen::McList | Screen::McDetail | Screen::McSubmit) {
            *self = Self::default();
        }
        abandoned
    }

    pub(super) fn fail_timeout(&mut self, message: &str) {
        if self.writing {
            self.uncertain = true;
        }
        self.request = None;
        self.writing = false;
        self.error = Some(message.to_owned());
    }
}

impl AppState {
    pub fn mc(&self) -> &McState {
        &self.mc
    }

    pub fn mc_mut(&mut self) -> &mut McState {
        &mut self.mc
    }

    fn request_mc(&mut self, request: Request) {
        if self.mc.loading() {
            return;
        }
        if !self.session.logged_in || !self.session.live_enabled {
            self.mc.error = Some("Sign in to use medical certificates.".into());
            return;
        }
        // A create performs validation plus creation; a scan has its own
        // 60-second server budget. The watchdog is only a recovery backstop for
        // a reply the worker never produces, so it is generous enough not to
        // pre-empt the worker's typed timeout.
        let writing = matches!(request, Request::Create { .. } | Request::Submit(_));
        let budget = match request {
            Request::Submit(_) => {
                apprewrite_core::mc::MC_SCAN_TIMEOUT + apprewrite_core::error::REQUEST_TIMEOUT * 2
            }
            Request::Create { .. } => apprewrite_core::mc::MC_SCAN_TIMEOUT * 3,
            _ => apprewrite_core::mc::MC_SCAN_TIMEOUT * 2,
        } + super::REPLY_WATCHDOG_SLACK;
        self.mc.error = None;
        self.mc.writing = writing;
        let id = self.worker.typed(TypedOp::Mc(Box::new(request)), mc::LABEL);
        self.mc.request = Some(id);
        self.pending.insert(
            id,
            super::PendingCall {
                label: mc::LABEL.to_owned(),
                started: std::time::Instant::now(),
                budget,
                mc: true,
                class_details_key: None,
                timetable_tests: false,
                oal_classes: false,
            },
        );
    }

    pub fn load_mc_list(&mut self) {
        if self.screen == Screen::McList && !self.mc.loading() {
            self.mc.lists = None;
            self.request_mc(Request::List(self.mc.tab, self.mc.filters.clone()));
        }
    }

    pub fn open_mc_detail(&mut self, index: usize) {
        if self.screen != Screen::McList || self.mc.loading() {
            return;
        }
        let Some(request) = self.mc.lists.as_ref().and_then(|lists| match self.mc.tab {
            McTab::Approval => lists.npal.get(index).cloned().map(Request::NpalDetail),
            McTab::Submission => lists
                .npgo
                .get(index)
                .map(|row| Request::NpgoDetail(row.leave_application.id.clone())),
        }) else {
            return;
        };
        self.navigate(Screen::McDetail);
        self.request_mc(request);
    }

    /// Fetch the attachment shown on the current MC detail. NPAL replies carry
    /// the filename; NPGo replies carry attachment metadata but the server
    /// action selects the local MC attachment by leave-application id.
    pub fn download_mc(&mut self) {
        if self.screen != Screen::McDetail || self.mc.loading() || self.mc.save_ticket.is_some() {
            return;
        }
        let request = match &self.mc.detail {
            Some(McDetail::Npal(row)) if !row.filename.trim().is_empty() => {
                Some(Request::Download(Download::Npal(Box::new(row.clone()))))
            }
            Some(McDetail::Npgo(row, attachments)) => attachments.first().map(|attachment| {
                Request::Download(Download::Npgo {
                    id: row.leave_application.id.clone(),
                    name: attachment.file_name.clone(),
                    file_type: attachment.file_type.clone(),
                })
            }),
            _ => None,
        };
        match request {
            Some(request) => {
                self.mc.download_note = None;
                self.request_mc(request);
            }
            None => {
                self.mc.error = Some("No attachment is available to download.".into());
            }
        }
    }

    pub fn load_mc_options(&mut self) {
        if self.screen == Screen::McSubmit {
            self.request_mc(Request::Options);
        }
    }

    pub fn apply_mc_pick(&mut self, ticket: i64, picked: apprewrite_platform::McPick) {
        if self.screen != Screen::McSubmit || self.mc.pick_ticket != Some(ticket) {
            return;
        }
        self.mc.pick_ticket = None;
        if let Some(picked) = picked {
            match picked.map_err(str::to_owned).and_then(|(name, bytes)| {
                McFile::new(name, bytes).map_err(|error| error.to_string())
            }) {
                Ok(file) => {
                    self.mc.file = Some(Arc::new(file));
                    self.mc.error = None;
                }
                Err(error) => self.mc.error = Some(error),
            }
        }
    }

    pub fn create_mc(&mut self) {
        if self.screen != Screen::McSubmit
            || self.mc.loading()
            || self.mc.pending.is_some()
            || self.mc.pick_ticket.is_some()
            || self.mc.uncertain
        {
            return;
        }
        let (Some(options), Some(file)) = (&self.mc.options, self.mc.file.clone()) else {
            self.mc.error = Some("Choose an attachment before continuing.".into());
            return;
        };
        if !options.toggle.partial_validation {
            return;
        }
        match self.mc.draft.prepare(&options.dropdowns) {
            Ok(application) => self.request_mc(Request::Create {
                application,
                file,
                is_singapore: !self.mc.draft.non_singapore_phone,
            }),
            Err(error) => self.mc.error = Some(error.to_string()),
        }
    }

    pub fn submit_mc(&mut self) {
        if self.screen != Screen::McSubmit
            || self.mc.loading()
            || self.mc.writing()
            || self.mc.uncertain()
        {
            return;
        }
        if !self.session.logged_in || !self.session.live_enabled {
            self.mc.error = Some("Sign in to submit a medical certificate.".into());
            return;
        }
        if let Some(pending) = self.mc.pending.clone() {
            self.request_mc(Request::Submit(Box::new(pending)));
        }
    }

    pub(super) fn apply_mc_reply(&mut self, reply: Reply) {
        self.timed_out_ids.remove(&reply.id);
        self.pending.remove(&reply.id);
        if self.mc.request != Some(reply.id) {
            return;
        }
        let was_writing = self.mc.writing;
        self.mc.request = None;
        self.mc.writing = false;
        match reply.result {
            Ok(ReplyPayload::Typed(value)) => match *value {
                TypedValue::Mc(response) => match *response {
                    Response::List(list) => self.mc.lists = Some(list),
                    Response::Detail(detail) => self.mc.detail = Some(detail),
                    Response::Downloaded(download) => self.mc.download = Some(download),
                    Response::Options(options) => self.mc.options = Some(options),
                    Response::Created(pending) => {
                        self.mc.pending = Some(pending);
                        self.mc.file = None;
                        self.mc.options = None;
                        self.mc.draft = McDraft::default();
                        self.mc.pick_ticket = None;
                    }
                    Response::Submitted { success, message } => {
                        self.back();
                        self.mc.pending = None;
                        self.mc.uncertain = false;
                        self.mc.submitted = success;
                        self.mc.error = if success {
                            None
                        } else if message.trim().is_empty() {
                            Some("NPGo did not submit the medical certificate.".into())
                        } else {
                            Some(message)
                        };
                        self.mc.lists = None;
                        self.mc.filters = McFilters::default();
                        self.mc.tab = if success {
                            McTab::Approval
                        } else {
                            McTab::Submission
                        };
                    }
                },
                _ => self.mc.error = Some("Unexpected response from NPGo.".into()),
            },
            Err(error) => {
                let uncertain = was_writing && error.message == crate::mc::WRITE_UNCERTAIN;
                if error.message == "not logged in" {
                    self.mc.error = Some("Your NPGo session has expired. Sign in again.".into());
                    if was_writing {
                        self.mc.uncertain = true;
                    }
                    // Reuse the app-wide one-shot refresh; the MC request is not
                    // replayed, so a write can never be duplicated.
                    self.on_session_expired(crate::mc::LABEL);
                } else {
                    if uncertain {
                        self.mc.uncertain = true;
                    }
                    self.mc.error = Some(error.message);
                }
            }
            _ => self.mc.error = Some("Unexpected response from NPGo.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{LiveError, LiveErrorKind, Worker};
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-mc-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn live_state(tag: &str) -> AppState {
        let mut state = AppState::new_with_worker(Some(temp_dir(tag)), Worker::new_recording());
        state.enter_live("Student");
        state
    }

    fn mc_reply(id: u64, value: Response) -> Reply {
        Reply {
            id,
            label: crate::mc::LABEL.to_owned(),
            result: Ok(ReplyPayload::Typed(Box::new(TypedValue::Mc(Box::new(
                value,
            ))))),
        }
    }

    #[test]
    fn mc_list_reply_populates_the_screen_and_clears_the_request() {
        let mut state = live_state("list");
        state.navigate(Screen::McList);
        state.load_mc_list();
        let id = state.mc.request.expect("list request");
        assert!(state.mc.loading());
        assert!(state.has_pending_work());

        state.worker.inject(mc_reply(
            id,
            Response::List(McLists {
                statuses: vec!["Pending".into()],
                ..Default::default()
            }),
        ));
        state.drain_replies();

        assert!(!state.mc.loading());
        assert!(!state.mc.writing());
        assert!(!state.has_pending_work());
        assert_eq!(
            state.mc.lists.as_ref().unwrap().statuses,
            ["Pending".to_owned()]
        );
        assert!(state.mc.error.is_none());
    }

    #[test]
    fn download_reply_hands_bytes_to_the_shell_and_save_result_is_shown() {
        let mut state = live_state("download");
        state.navigate(Screen::McDetail);
        state.mc.detail = Some(McDetail::Npal(McNpalRow {
            filename: "record.pdf".into(),
            ..Default::default()
        }));
        state.download_mc();
        let id = state.mc.request.expect("download request");
        assert!(state.mc.loading());

        state.worker.inject(mc_reply(
            id,
            Response::Downloaded(McDownload {
                name: "record.pdf".into(),
                mime: "application/pdf".into(),
                bytes: b"%PDF".to_vec(),
            }),
        ));
        state.drain_replies();

        let download = state.mc_mut().take_download().expect("download bytes");
        assert_eq!(download.name, "record.pdf");
        assert_eq!(download.mime, "application/pdf");
        assert_eq!(download.bytes, b"%PDF");
        assert!(state.mc_mut().take_download().is_none());

        state.mc_mut().begin_save(7);
        assert_eq!(state.mc().save_ticket, Some(7));
        state
            .mc_mut()
            .finish_save(7, apprewrite_platform::McSaveResult::Saved);
        assert_eq!(state.mc().save_ticket, None);
        assert_eq!(
            state.mc().download_note.as_deref(),
            Some("Attachment saved.")
        );
    }

    #[test]
    fn submit_success_returns_to_the_list_and_shows_the_confirmation() {
        let mut state = live_state("submitted");
        state.navigate(Screen::McList);
        state.navigate(Screen::McSubmit);
        state.mc.request = Some(9);
        state.mc.writing = true;

        state.worker.inject(mc_reply(
            9,
            Response::Submitted {
                success: true,
                message: String::new(),
            },
        ));
        state.drain_replies();

        assert_eq!(state.screen, Screen::McList);
        assert!(state.mc.submitted);
        assert!(!state.mc.writing());
        assert!(!state.mc.loading());
        assert!(state.mc.lists.is_none());
        assert_eq!(state.mc.tab, McTab::Approval);

        // Starting another submission clears the previous success notice.
        state.navigate(Screen::McSubmit);
        assert!(!state.mc.submitted);
    }

    #[test]
    fn an_allowed_but_unsuccessful_scan_returns_to_the_submission_tab() {
        let mut state = live_state("scan-failed");
        state.navigate(Screen::McList);
        state.navigate(Screen::McSubmit);
        state.mc.request = Some(10);
        state.mc.writing = true;

        state.worker.inject(mc_reply(
            10,
            Response::Submitted {
                success: false,
                message: "The attached document could not be scanned.".into(),
            },
        ));
        state.drain_replies();

        assert_eq!(state.screen, Screen::McList);
        assert!(!state.mc.submitted);
        assert_eq!(state.mc.tab, McTab::Submission);
        assert_eq!(
            state.mc.error.as_deref(),
            Some("The attached document could not be scanned.")
        );
        assert!(!state.mc.uncertain());
    }

    #[test]
    fn an_uncertain_write_blocks_another_submission_until_leave() {
        let mut state = live_state("uncertain");
        state.navigate(Screen::McList);
        state.navigate(Screen::McSubmit);
        state.mc.request = Some(11);
        state.mc.writing = true;

        state.worker.inject(Reply {
            id: 11,
            label: crate::mc::LABEL.to_owned(),
            result: Err(LiveError {
                kind: LiveErrorKind::Other,
                message: crate::mc::WRITE_UNCERTAIN.to_owned(),
            }),
        });
        state.drain_replies();

        assert!(state.mc.uncertain());
        assert!(!state.mc.writing());
        assert!(state.mc.error.is_some());
        // A second write is ignored while the outcome is unknown.
        state.create_mc();
        assert!(!state.mc.loading());

        state.back();
        assert_eq!(state.screen, Screen::McList);
        assert!(!state.mc.uncertain());
    }

    #[test]
    fn session_expiry_is_screen_local_and_does_not_log_private_data() {
        let mut state = live_state("expired");
        state.navigate(Screen::McSubmit);
        state.mc.request = Some(12);
        state.mc.writing = true;
        let before = state.log.len();

        state.worker.inject(Reply {
            id: 12,
            label: crate::mc::LABEL.to_owned(),
            result: Err(LiveError {
                kind: LiveErrorKind::Other,
                message: "not logged in".to_owned(),
            }),
        });
        state.drain_replies();

        assert_eq!(
            state.mc.error.as_deref(),
            Some("Your NPGo session has expired. Sign in again.")
        );
        assert!(state.mc.uncertain());
        assert!(
            state.log[before..]
                .iter()
                .all(|line| !line.contains("not logged in"))
        );
    }
}
