//! The saved student account and its profile directory.
//!
//! `accounts.json` lives in the data directory root beside `settings.json`.
//! Each record owns one profile directory for its per-student files
//! (timetable, barcode). The first account ever bound keeps the legacy root
//! profile so data written by single-account builds stays with its owner;
//! every later account gets `accounts/<key>/`.
//!
//! A record may hold the NPGo cookie header captured from the WebView so the
//! session can be restored without a new Microsoft sign-in, plus a snapshot of
//! its Microsoft sign-in cookies for silent refreshes. The file is written
//! app-private (0600 on Unix) and its values are never logged.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::storage::write_private_file;

pub const ACCOUNTS_FILE: &str = "accounts.json";
pub const CORRUPT_ACCOUNTS_FILE: &str = "accounts.json.corrupt";
pub const ROOT_OWNER_FILE: &str = "root-profile-owner";
pub const ACCOUNTS_DIR: &str = "accounts";

/// Shown when a record has neither a name nor a student number yet.
pub const ACCOUNT_LABEL_FALLBACK: &str = "Saved account";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountRecord {
    /// Stable local key. Also the profile directory name unless
    /// `root_profile` is set.
    pub key: String,
    pub student_id: String,
    pub student_number: String,
    pub name: String,
    /// The profile lives in the data directory root (the legacy layout).
    pub root_profile: bool,
    /// NPGo cookie header for this account's session. Empty means the
    /// account is signed out and needs a visible sign-in to be used again.
    pub cookies: String,
    /// Microsoft sign-in cookie snapshot (`login.microsoftonline.com`,
    /// `login.live.com`) in the platform's opaque `url<TAB>header` lines. It
    /// is swapped into the WebView jar before a silent refresh for this
    /// account so the identity provider signs in this student, not whichever
    /// account it cached last. Empty when never captured.
    pub identity_cookies: String,
    /// Unix seconds of the last time this account became active.
    pub last_used: i64,
}

/// Credentials never reach logs or panic messages through `Debug`.
pub(crate) fn redacted(value: &str) -> &'static str {
    if value.trim().is_empty() {
        "<empty>"
    } else {
        "<redacted>"
    }
}

impl std::fmt::Debug for AccountRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountRecord")
            .field("key", &self.key)
            .field("student_id", &self.student_id)
            .field("student_number", &self.student_number)
            .field("name", &self.name)
            .field("root_profile", &self.root_profile)
            .field("cookies", &redacted(&self.cookies))
            .field("identity_cookies", &redacted(&self.identity_cookies))
            .field("last_used", &self.last_used)
            .finish()
    }
}

impl AccountRecord {
    /// Identity match on either stable field. The server sometimes omits the
    /// student id, so the student number alone still finds the record.
    pub fn matches(&self, student_id: &str, student_number: &str) -> bool {
        let id = student_id.trim();
        let number = student_number.trim();
        (!id.is_empty() && self.student_id == id)
            || (!number.is_empty() && self.student_number == number)
    }

    /// Both stable fields present and equal: preferred over a partial match.
    fn matches_exactly(&self, student_id: &str, student_number: &str) -> bool {
        let id = student_id.trim();
        let number = student_number.trim();
        !id.is_empty()
            && !number.is_empty()
            && self.student_id == id
            && self.student_number == number
    }

    pub fn signed_in(&self) -> bool {
        !self.cookies.trim().is_empty()
    }

    pub fn label(&self) -> &str {
        if !self.name.trim().is_empty() {
            self.name.trim()
        } else if !self.student_number.trim().is_empty() {
            self.student_number.trim()
        } else {
            ACCOUNT_LABEL_FALLBACK
        }
    }

    pub fn profile_dir(&self, root: &str) -> String {
        if self.root_profile || root == "<unavailable>" {
            root.to_owned()
        } else {
            Path::new(root)
                .join(ACCOUNTS_DIR)
                .join(&self.key)
                .display()
                .to_string()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountsFile {
    /// Key of the account whose profile is loaded.
    pub active: Option<String>,
    /// Key of the account that runs the app.
    pub primary: Option<String>,
    pub accounts: Vec<AccountRecord>,
    /// Set while a session swap has its cookies in the shared WebView jar:
    /// the active account's jar to put back if the app stops before the swap
    /// ends.
    pub pending_restore: Option<JarRestore>,
    /// The root profile's owner is unknown (the registry was lost): no new
    /// account may claim it, so one student's data never reaches another.
    pub root_locked: bool,
    /// Primary account whose profile already took in the saved timetables
    /// that earlier builds kept under other profiles.
    pub saved_merged_into: Option<String>,
}

/// The active account's cookies saved before a session swap replaces the jar.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JarRestore {
    pub cookies: String,
    pub identity_cookies: String,
}

impl std::fmt::Debug for JarRestore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JarRestore")
            .field("cookies", &redacted(&self.cookies))
            .field("identity_cookies", &redacted(&self.identity_cookies))
            .finish()
    }
}

/// Outcome of binding a verified identity to the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub key: String,
    pub created: bool,
}

impl AccountsFile {
    pub fn find(&self, key: &str) -> Option<&AccountRecord> {
        self.accounts.iter().find(|record| record.key == key)
    }

    pub fn find_mut(&mut self, key: &str) -> Option<&mut AccountRecord> {
        self.accounts.iter_mut().find(|record| record.key == key)
    }

    pub fn active(&self) -> Option<&AccountRecord> {
        self.active.as_deref().and_then(|key| self.find(key))
    }

    /// The record for a verified identity: an exact match on both fields
    /// first, then a match on either one.
    pub fn lookup(&self, student_id: &str, student_number: &str) -> Option<&AccountRecord> {
        self.position(student_id, student_number)
            .map(|index| &self.accounts[index])
    }

    fn position(&self, student_id: &str, student_number: &str) -> Option<usize> {
        self.accounts
            .iter()
            .position(|record| record.matches_exactly(student_id, student_number))
            .or_else(|| {
                self.accounts
                    .iter()
                    .position(|record| record.matches(student_id, student_number))
            })
    }

    /// Record a verified identity, creating the account if it is new, and
    /// refresh its display fields. `cookies` replaces the stored header only
    /// when non-empty, so an identity read without a capturable header (for
    /// example a code-exchange sign-in) keeps an earlier usable session.
    pub fn bind(
        &mut self,
        student_id: &str,
        student_number: &str,
        name: &str,
        cookies: &str,
        now: i64,
    ) -> Option<Bound> {
        self.bind_with_root_owner(student_id, student_number, name, cookies, now, None)
    }

    /// [`Self::bind`], where `root_owner` is the key recorded as owning the
    /// root profile. A new account only claims the root profile when no
    /// record holds it and no other student is recorded as its owner, so a
    /// lost registry never hands one student's root data to another.
    pub fn bind_with_root_owner(
        &mut self,
        student_id: &str,
        student_number: &str,
        name: &str,
        cookies: &str,
        now: i64,
        root_owner: Option<&str>,
    ) -> Option<Bound> {
        let identity = identity(student_id, student_number)?;
        let index = self.position(student_id, student_number);
        let (index, created) = match index {
            Some(index) => (index, false),
            None => {
                let base = account_key(&identity);
                let root_profile = !self.root_locked
                    && !self.accounts.iter().any(|record| record.root_profile)
                    && root_owner.is_none_or(|owner| owner == base);
                let key = self.unique_key(&base);
                self.accounts.push(AccountRecord {
                    key,
                    root_profile,
                    ..Default::default()
                });
                (self.accounts.len() - 1, true)
            }
        };
        let record = &mut self.accounts[index];
        if !student_id.trim().is_empty() {
            record.student_id = student_id.trim().to_owned();
        }
        if !student_number.trim().is_empty() {
            record.student_number = student_number.trim().to_owned();
        }
        if !name.trim().is_empty() {
            record.name = name.trim().to_owned();
        }
        if !cookies.trim().is_empty() {
            record.cookies = cookies.trim().to_owned();
        }
        if created {
            record.last_used = now;
        }
        Some(Bound {
            key: record.key.clone(),
            created,
        })
    }

    pub fn remove(&mut self, key: &str) -> Option<AccountRecord> {
        let index = self.accounts.iter().position(|record| record.key == key)?;
        if self.active.as_deref() == Some(key) {
            self.active = None;
        }
        if self.primary.as_deref() == Some(key) {
            self.primary = None;
        }
        let removed = self.accounts.remove(index);
        self.ensure_primary();
        Some(removed)
    }

    pub fn primary(&self) -> Option<&AccountRecord> {
        self.primary.as_deref().and_then(|key| self.find(key))
    }

    /// Record a primary account when none (or a removed one) is recorded: the
    /// earliest added, which is the root profile's owner when there is one.
    /// Returns whether it changed.
    pub fn ensure_primary(&mut self) -> bool {
        if self.primary().is_some() {
            return false;
        }
        let pick = self
            .accounts
            .iter()
            .find(|record| record.root_profile)
            .or_else(|| self.accounts.first())
            .map(|record| record.key.clone());
        let changed = self.primary != pick;
        self.primary = pick;
        changed
    }

    fn unique_key(&self, base: &str) -> String {
        if self.find(base).is_none() {
            return base.to_owned();
        }
        let mut suffix = 2;
        loop {
            let candidate = format!("{base}-{suffix}");
            if self.find(&candidate).is_none() {
                return candidate;
            }
            suffix += 1;
        }
    }
}

/// Stable identity: the student id wins, the student number is the fallback.
pub fn identity(student_id: &str, student_number: &str) -> Option<String> {
    let id = student_id.trim();
    if !id.is_empty() {
        return Some(id.to_owned());
    }
    let number = student_number.trim();
    (!number.is_empty()).then(|| number.to_owned())
}

/// Directory-safe key for an identity. Plain ASCII identities are used as-is;
/// anything else is hex-encoded so it can never escape `accounts/`.
pub fn account_key(identity: &str) -> String {
    let plain = !identity.is_empty()
        && identity.len() <= 64
        && identity
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if plain {
        identity.to_owned()
    } else {
        let hex: String = identity
            .bytes()
            .take(64)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("x{hex}")
    }
}

/// Read the registry. A missing file is an empty registry. A file that is not
/// valid JSON is renamed to `accounts.json.corrupt` (kept for inspection) and
/// reported, so the caller starts clean instead of overwriting it.
pub fn read_accounts(directory: &str) -> Result<AccountsFile, String> {
    if directory == "<unavailable>" {
        return Ok(AccountsFile::default());
    }
    let path = Path::new(directory).join(ACCOUNTS_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AccountsFile::default());
        }
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    let mut file: AccountsFile = match serde_json::from_str(&text) {
        Ok(file) => file,
        Err(err) => {
            let aside = Path::new(directory).join(CORRUPT_ACCOUNTS_FILE);
            let moved = match std::fs::rename(&path, &aside) {
                Ok(()) => format!("moved to {CORRUPT_ACCOUNTS_FILE}"),
                Err(rename) => format!("could not be moved aside ({rename})"),
            };
            return Err(format!(
                "{ACCOUNTS_FILE} is not valid accounts JSON ({err}); {moved}"
            ));
        }
    };
    // Never trust a key read from disk as a path component.
    file.accounts
        .retain(|record| !record.key.is_empty() && account_key(&record.key) == record.key);
    if file
        .active
        .as_deref()
        .is_some_and(|key| file.find(key).is_none())
    {
        file.active = None;
    }
    Ok(file)
}

pub fn write_accounts(directory: &str, file: &AccountsFile) -> Result<(), String> {
    if directory == "<unavailable>" {
        return Err("app storage directory is unavailable".to_owned());
    }
    let text = serde_json::to_string_pretty(file)
        .map_err(|err| format!("cannot encode accounts: {err}"))?;
    write_private_file(&Path::new(directory).join(ACCOUNTS_FILE), text.as_bytes())
        .map_err(|err| format!("cannot write accounts: {err}"))
}

/// Key of the student who owns the root profile, kept outside the registry
/// so it survives a lost or corrupt `accounts.json`.
pub fn read_root_owner(directory: &str) -> Option<String> {
    if directory == "<unavailable>" {
        return None;
    }
    let text = std::fs::read_to_string(Path::new(directory).join(ROOT_OWNER_FILE)).ok()?;
    let key = text.trim();
    (!key.is_empty() && account_key(key) == key).then(|| key.to_owned())
}

pub fn write_root_owner(directory: &str, key: &str) -> Result<(), String> {
    if directory == "<unavailable>" {
        return Err("app storage directory is unavailable".to_owned());
    }
    write_private_file(&Path::new(directory).join(ROOT_OWNER_FILE), key.as_bytes())
        .map_err(|err| format!("cannot write the root profile owner: {err}"))
}

pub fn remove_root_owner(directory: &str) {
    if directory != "<unavailable>" {
        let _ = std::fs::remove_file(Path::new(directory).join(ROOT_OWNER_FILE));
    }
}

/// Create a profile directory readable only by the app (0700 on Unix).
pub fn create_profile_dir(path: &str) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(0o700);
        builder.create(path)?;
        // Directories created by earlier builds get the same mode.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        builder.create(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_account_claims_the_root_profile_and_later_ones_get_a_directory() {
        let mut file = AccountsFile::default();
        let first = file.bind("S1", "N1", "One", "nr2Users=a", 1).unwrap();
        assert!(first.created);
        let second = file.bind("S2", "N2", "Two", "nr2Users=b", 2).unwrap();
        assert!(second.created);
        assert!(file.find(&first.key).unwrap().root_profile);
        let two = file.find(&second.key).unwrap();
        assert!(!two.root_profile);
        assert_eq!(two.profile_dir("/data"), {
            Path::new("/data")
                .join(ACCOUNTS_DIR)
                .join("S2")
                .display()
                .to_string()
        });
        assert_eq!(file.find(&first.key).unwrap().profile_dir("/data"), "/data");
    }

    #[test]
    fn rebinding_matches_either_identity_field_and_keeps_a_usable_session() {
        let mut file = AccountsFile::default();
        let bound = file.bind("", "N1", "One", "nr2Users=a", 1).unwrap();
        let again = file.bind("S1", "N1", "", "", 5).unwrap();
        assert_eq!(bound.key, again.key);
        assert!(!again.created);
        let record = file.find(&bound.key).unwrap();
        assert_eq!(record.student_id, "S1");
        assert_eq!(record.name, "One");
        assert_eq!(record.cookies, "nr2Users=a");
        assert_eq!(record.last_used, 1, "rebinding is not a new activation");
        assert!(file.bind("", "", "Nobody", "x", 1).is_none());
    }

    #[test]
    fn keys_are_directory_safe() {
        assert_eq!(account_key("S123_a-b"), "S123_a-b");
        let odd = account_key("../evil");
        assert!(odd.starts_with('x'));
        assert!(odd.bytes().all(|b| b.is_ascii_alphanumeric()));
    }

    #[test]
    fn removing_the_root_owner_lets_the_next_account_claim_root() {
        let mut file = AccountsFile::default();
        let first = file.bind("S1", "", "One", "", 1).unwrap();
        file.active = Some(first.key.clone());
        file.remove(&first.key);
        assert!(file.active.is_none());
        let next = file.bind("S2", "", "Two", "", 2).unwrap();
        assert!(file.find(&next.key).unwrap().root_profile);
    }

    #[test]
    fn registry_round_trips_and_drops_unsafe_keys() {
        let dir = std::env::temp_dir().join(format!(
            "apprewrite-accounts-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let directory = dir.display().to_string();
        assert_eq!(read_accounts(&directory).unwrap(), AccountsFile::default());
        let mut file = AccountsFile::default();
        let bound = file.bind("S1", "N1", "One", "nr2Users=a", 1).unwrap();
        file.active = Some(bound.key);
        write_accounts(&directory, &file).unwrap();
        assert_eq!(read_accounts(&directory).unwrap(), file);

        std::fs::write(
            dir.join(ACCOUNTS_FILE),
            r#"{"active":"../x","accounts":[{"key":"../x"}]}"#,
        )
        .unwrap();
        let loaded = read_accounts(&directory).unwrap();
        assert!(loaded.accounts.is_empty());
        assert!(loaded.active.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_registry_is_moved_aside() {
        let dir = std::env::temp_dir().join(format!(
            "apprewrite-accounts-corrupt-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let directory = dir.display().to_string();
        std::fs::write(dir.join(ACCOUNTS_FILE), "{not json").unwrap();
        assert!(read_accounts(&directory).is_err());
        assert!(!dir.join(ACCOUNTS_FILE).exists());
        assert!(dir.join(CORRUPT_ACCOUNTS_FILE).exists());
        assert_eq!(read_accounts(&directory).unwrap(), AccountsFile::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_exact_match_wins_over_a_partial_one() {
        let mut file = AccountsFile::default();
        // Two records that share a student number (bad server data).
        file.bind("S1", "N1", "One", "", 1).unwrap();
        file.bind("S2", "", "Two", "", 2).unwrap();
        file.find_mut("S2").unwrap().student_number = "N1".to_owned();
        file.find_mut("S1").unwrap().student_number = "N9".to_owned();
        assert_eq!(file.lookup("S2", "N1").unwrap().key, "S2");
    }

    #[test]
    fn a_recorded_root_owner_keeps_root_from_other_students() {
        let mut file = AccountsFile::default();
        let other = file
            .bind_with_root_owner("S2", "", "Two", "", 1, Some("S1"))
            .unwrap();
        assert!(!file.find(&other.key).unwrap().root_profile);
        let owner = file
            .bind_with_root_owner("S1", "", "One", "", 2, Some("S1"))
            .unwrap();
        assert!(file.find(&owner.key).unwrap().root_profile);
    }

    #[test]
    fn debug_output_never_shows_cookies() {
        let record = AccountRecord {
            cookies: "nr2Users=secret".to_owned(),
            identity_cookies: "x\tESTSAUTH=secret".to_owned(),
            ..Default::default()
        };
        assert!(!format!("{record:?}").contains("secret"));
    }
}
