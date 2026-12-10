//! Multi-account commands: binding a verified identity to a saved account,
//! switching, adding and removing accounts, and loading the active profile.
//!
//! Identity is only trusted from a card reply. Adopting a cookie header proves
//! a session exists, not whose it is, so the profile (timetable, barcode) is
//! chosen when the card names the student.

use apprewrite_api::view::validate_barcode_png;

use crate::accounts::{self, AccountRecord};
use crate::storage;

use super::AppState;

/// Profile used while no account is active but the root profile belongs to
/// one. Not a valid account key, so it can never collide with one.
const UNBOUND_PROFILE: &str = ".signed-out";

impl AppState {
    /// Saved accounts, in the order they were added.
    pub fn accounts(&self) -> &[AccountRecord] {
        &self.accounts.accounts
    }

    /// The account whose profile is loaded, if one is bound.
    pub fn active_account(&self) -> Option<&AccountRecord> {
        self.accounts.active()
    }

    /// Whether the root profile's files belong to some student, so they may
    /// not be shown while no account is active.
    fn root_owned(&self) -> bool {
        self.accounts.root_locked
            || self
                .accounts
                .accounts
                .iter()
                .any(|record| record.root_profile)
    }

    fn profile_dir_for(&self, key: Option<&str>) -> String {
        match key.and_then(|key| self.accounts.find(key)) {
            Some(record) => record.profile_dir(&self.storage.directory),
            None if self.root_owned() && self.storage.directory != "<unavailable>" => {
                std::path::Path::new(&self.storage.directory)
                    .join(accounts::ACCOUNTS_DIR)
                    .join(UNBOUND_PROFILE)
                    .display()
                    .to_string()
            }
            None => self.storage.directory.clone(),
        }
    }

    /// Load the active account's timetable and barcode, replacing whatever
    /// profile was loaded before. Without an active account this is the
    /// storage root (where single-account builds kept them) unless the root
    /// belongs to a saved account; then it is an empty scratch profile.
    pub(super) fn load_profile(&mut self) {
        let dir = self.profile_dir_for(self.accounts.active.as_deref());
        if dir != self.storage.directory {
            if dir.ends_with(UNBOUND_PROFILE) {
                // Nothing written while signed out may reach the next student.
                storage::remove_profile_files(&dir);
            }
            if let Err(err) = accounts::create_profile_dir(&dir) {
                self.log
                    .push(format!("Account profile directory unavailable: {err}"));
            }
        }
        self.profile_dir = dir;
        self.linked.invalidate_shared();
        // Keep the previous session's barcode available for same-student reuse.
        // It stays hidden from every screen until a fresh card reply proves it
        // belongs to the current session. Identity is still unknown here, so
        // the owner is restored only alongside a valid image; invalid bytes and
        // orphaned owner metadata are dropped.
        self.barcode_proven = false;
        self.barcode = match storage::read_barcode(&self.profile_dir).and_then(validate_barcode_png)
        {
            Some(png) => Some(apprewrite_api::Barcode {
                png,
                owner: storage::read_barcode_owner(&self.profile_dir),
            }),
            None => {
                storage::remove_barcode(&self.profile_dir);
                None
            }
        };
        // Saved timetable data is user-owned, never session data. A corrupt
        // file is ignored with a visible notice rather than crashing startup.
        self.custom_classes.clear();
        self.saved_timetables.clear();
        self.timetable_notice = None;
        self.timetable_selected = None;
        self.saved_view = None;
        match storage::read_timetable(&self.profile_dir) {
            Ok(loaded) => {
                self.custom_classes = loaded.custom_classes;
                self.saved_timetables = loaded.saved;
                if loaded.skipped > 0 {
                    let notice = format!(
                        "Saved timetable: ignored {} unusable class(es).",
                        loaded.skipped
                    );
                    self.log.push(notice.clone());
                    self.timetable_notice = Some(notice);
                }
            }
            Err(err) => {
                let notice = format!("Saved timetable could not be read and was ignored: {err}");
                self.log.push(notice.clone());
                self.status = notice.clone();
                self.timetable_notice = Some(notice);
            }
        }
        // Merge, never replace: a scan from the current session is newer than
        // what this profile stored last time.
        self.load_home_marks();
    }

    pub(super) fn save_accounts(&mut self) {
        if self.storage.directory == "<unavailable>" {
            return;
        }
        if let Err(err) = accounts::write_accounts(&self.storage.directory, &self.accounts) {
            self.log.push(format!("Saved accounts: {err}"));
        }
    }

    /// Make `key` the active account and load its profile if it differs from
    /// the one already loaded. The caller saves the registry.
    fn select_account(&mut self, key: &str) {
        self.accounts.active = Some(key.to_owned());
        if let Some(record) = self.accounts.find_mut(key) {
            record.last_used = chrono::Utc::now().timestamp();
        }
        if self.profile_dir_for(Some(key)) != self.profile_dir {
            self.load_profile();
        }
    }

    /// The stored session of `key` was revoked or rejected; keep the account
    /// and its profile, but require a visible sign-in to use it again.
    pub(super) fn forget_account_session(&mut self, key: &str) {
        let changed = self.accounts.find_mut(key).is_some_and(|record| {
            let had = record.signed_in();
            record.cookies.clear();
            had
        });
        if changed {
            self.save_accounts();
        }
    }

    /// Bind the identity named by a card reply to a saved account, creating
    /// one for a new student, and load that account's profile. Only a visible
    /// sign-in the user started may name a different student than the
    /// expected one: then that student's profile is loaded instead of mixing
    /// data, with a notice. A restore or refresh that comes back as someone
    /// else is dropped as a failed sign-in, see
    /// [`Self::reject_other_identity`]. Returns false in that case. The
    /// registry is written once, and only when something changed.
    pub(super) fn bind_account(&mut self, student: &apprewrite_core::model::StudentInfo) -> bool {
        let expected = self
            .switching_to
            .clone()
            .or_else(|| self.accounts.active.clone())
            .or_else(|| self.accounts.primary.clone());
        if !self.session_explicit
            && accounts::identity(&student.student_id, &student.student_number).is_some()
            && let Some(expected) = expected.filter(|expected| {
                self.accounts
                    .lookup(&student.student_id, &student.student_number)
                    .is_none_or(|record| record.key != *expected)
            })
        {
            self.reject_other_identity(&expected, student);
            return false;
        }
        let before = self.accounts.clone();
        let now = chrono::Utc::now().timestamp();
        let root_owner = accounts::read_root_owner(&self.storage.directory);
        let Some(bound) = self.accounts.bind_with_root_owner(
            &student.student_id,
            &student.student_number,
            &student.name,
            &self.session_cookies,
            now,
            root_owner.as_deref(),
        ) else {
            // No identity to bind; nothing was rejected either.
            return true;
        };
        if bound.created
            && root_owner.is_none()
            && self
                .accounts
                .find(&bound.key)
                .is_some_and(|record| record.root_profile)
            && let Err(err) = accounts::write_root_owner(&self.storage.directory, &bound.key)
        {
            self.log.push(format!("Saved accounts: {err}"));
        }
        let label_of = |state: &Self, key: &str| {
            state
                .accounts
                .find(key)
                .map(|record| record.label().to_owned())
                .unwrap_or_else(|| accounts::ACCOUNT_LABEL_FALLBACK.to_owned())
        };
        let previous = self.accounts.active.clone();
        let expected = self.switching_to.take().or(previous.clone());
        if let Some(expected) = expected.filter(|expected| *expected != bound.key) {
            let message = format!(
                "Signed in as {} instead of {}.",
                label_of(self, &bound.key),
                label_of(self, &expected)
            );
            self.log.push(message.clone());
            self.view.notice(message);
        }
        if self.accounts.active.as_deref() != Some(bound.key.as_str()) {
            self.select_account(&bound.key);
        }
        if self.session_explicit {
            // The student who signed in on the Login screen is the account.
            self.accounts.primary = Some(bound.key.clone());
        } else {
            self.accounts.ensure_primary();
        }
        self.session_bound_key = Some(bound.key.clone());
        self.capture_identity_cookies(&bound.key);
        if self.accounts != before {
            self.save_accounts();
        }
        // A schedule that arrived before the card can be cached now that the
        // session is known to belong to this account.
        self.save_active_schedule_cache();
        true
    }

    /// A restore, refresh or switch signed in `student` instead of the
    /// expected account. Nothing of that session is kept: the expected
    /// account's NPGo and Microsoft cookies go back into the jar, it stays
    /// active, and the Login screen asks for it again.
    fn reject_other_identity(
        &mut self,
        expected: &str,
        student: &apprewrite_core::model::StudentInfo,
    ) {
        let other = [&student.name, &student.student_number, &student.student_id]
            .into_iter()
            .map(|value| value.trim())
            .find(|value| !value.is_empty())
            .unwrap_or(accounts::ACCOUNT_LABEL_FALLBACK)
            .to_owned();
        let main = self
            .accounts
            .find(expected)
            .map(|record| record.label().to_owned())
            .unwrap_or_else(|| accounts::ACCOUNT_LABEL_FALLBACK.to_owned());
        let message = format!("Signed in as {other}; sign in again as {main}.");
        self.log.push(format!(
            "Sign-in named another student; kept {main} and dropped the session"
        ));
        let restore = self
            .accounts
            .find(expected)
            .map(|record| accounts::JarRestore {
                cookies: record.cookies.clone(),
                identity_cookies: record.identity_cookies.clone(),
            })
            .unwrap_or_default();
        self.end_session_locally();
        self.put_back_jar(&restore);
        if self.accounts.active.as_deref() != Some(expected) {
            self.select_account(expected);
        }
        self.save_accounts();
        self.status = message.clone();
        self.login.message = message.clone();
        self.view.notice(message);
    }

    /// Copy the jar's Microsoft sign-in cookies to `key` (the caller saves).
    /// Skipped while a web session probe owns the jar. Returns whether the
    /// record changed.
    fn capture_identity_cookies(&mut self, key: &str) -> bool {
        if self.linked.owns_webview() {
            return false;
        }
        let snapshot = match apprewrite_platform::export_identity_cookies() {
            Ok(snapshot) if !snapshot.trim().is_empty() => snapshot,
            Ok(_) => return false,
            Err(err) => {
                self.log.push(format!("Saved accounts: {err}"));
                return false;
            }
        };
        self.accounts.find_mut(key).is_some_and(|record| {
            let changed = record.identity_cookies != snapshot;
            record.identity_cookies = snapshot;
            changed
        })
    }

    /// Drop the live session and everything in flight for it, without
    /// revoking it on the server or touching the saved accounts.
    fn end_session_locally(&mut self) {
        self.cancel_sso();
        if let Err(err) = crate::notifications::clear_session_reminders() {
            self.log.push(format!("IPL reminders: {err}"));
        }
        self.auto_login.attempted = true;
        self.auto_login.restoring = false;
        self.auto_login.refreshing = false;
        self.auto_login.reset_warmup();
        self.auto_login.refresh_unconfirmed = false;
        self.auto_login.refresh_failures = 0;
        self.auto_login.refresh_retry_after = None;
        self.invalidate_pending();
        self.session_cookies.clear();
        self.switching_to = None;
        self.session_explicit = false;
        self.reset_live_session();
        // The barcode files stay in the outgoing account's profile.
        self.barcode = None;
        self.barcode_proven = false;
        self.last_error = None;
    }

}

