//! In-app update check, APK download and installation hand-off.
//!
//! The app talks only to the public R2 endpoint behind `npgo.araara.cc`.
//! Network work runs on a worker thread so the frame loop never blocks; the
//! worker wakes egui when it finishes. Android verifies the APK signing
//! certificate during installation, so a package signed by another key can
//! never replace this app.

use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use apprewrite_platform as platform;

/// Public update manifest served from the R2 custom domain.
pub const MANIFEST_URL: &str = "https://npgo.araara.cc/manifest.json";
/// Only release APKs on this host may be downloaded. The manifest is expected
/// to point here; anything else is rejected before a request is made.
const APK_HOST: &str = "npgo.araara.cc";
/// Hard ceiling for a release APK, so a broken manifest cannot exhaust storage.
const MAX_APK_BYTES: u64 = 120 * 1024 * 1024;
/// Automatic checks run at most once per 24 hours.
const CHECK_INTERVAL_SECS: i64 = 24 * 60 * 60;
const USER_AGENT: &str = concat!("NPGoRust/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version_code: u64,
    version_name: String,
    apk: String,
    sha256: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    notes: String,
}

/// A validated newer release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version_code: u64,
    pub version_name: String,
    pub apk_url: String,
    pub sha256: String,
    pub size: u64,
    /// At most three release-note lines for the prompt.
    pub summary: String,
    /// Full release notes, kept for a future "What's new" screen.
    pub notes: String,
}

/// Current state of the updater. The app renders a prompt for the terminal
/// states and a progress line while work is in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading(UpdateInfo),
    /// Downloaded and hash-checked, but Android still needs the user to allow
    /// NPGo to install unknown apps.
    NeedsPermission(UpdateInfo),
    /// Downloaded and hash-checked; the installer prompt has been opened.
    Ready(UpdateInfo),
    Failed(String),
}

impl Phase {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading(_) | Self::Ready(_))
    }
}

enum Message {
    Checked(Result<CheckOutcome, String>),
    /// Whole-percent download progress, coalesced by `poll`.
    Progress(u8),
    Downloaded(Result<PathBuf, String>),
    Installed(Result<(), String>),
}

enum CheckOutcome {
    UpToDate,
    Available(UpdateInfo),
}

pub struct Updater {
    phase: Phase,
    receiver: Option<Receiver<Message>>,
    /// Whether the current check was requested from Settings rather than the
    /// daily launch check. Only manual results get an "up to date" prompt.
    manual: bool,
    /// Version the user dismissed, so a completed download does not reopen a
    /// closed prompt in the same launch.
    dismissed: Option<u64>,
    /// Verified package waiting for the install permission, reused when the
    /// user returns from the settings screen.
    ready: Option<PathBuf>,
    /// Download progress in whole percent. `None` means the package size is
    /// unknown, so the prompt shows an indeterminate spinner instead of a bar.
    progress: Option<u8>,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            receiver: None,
            manual: false,
            dismissed: None,
            ready: None,
            progress: None,
        }
    }
}

impl Updater {
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn manual(&self) -> bool {
        self.manual
    }

    /// Download progress in whole percent, or `None` while the total size is
    /// unknown or no download is running.
    pub fn progress(&self) -> Option<u8> {
        self.progress
    }

    /// Whether a daily automatic check is due. A missing timestamp (`0`) means
    /// the app predates the updater, so the first launch checks immediately.
    /// A clock that moved backwards also triggers a check rather than waiting
    /// out a bogus interval.
    pub fn should_auto_check(last_check: i64, now: i64) -> bool {
        if last_check <= 0 || now <= 0 {
            return true;
        }
        now < last_check || now - last_check >= CHECK_INTERVAL_SECS
    }

    pub fn start_check(&mut self, installed_version_code: u64, manual: bool) {
        if self.phase.is_busy() {
            return;
        }
        self.manual = manual;
        self.dismissed = None;
        self.progress = None;
        self.phase = Phase::Checking;
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        std::thread::spawn(move || {
            let result = check(installed_version_code);
            let _ = sender.send(Message::Checked(result));
            platform::wake_ui();
        });
    }

    /// Download and verify the APK for `info`, then hand it to Android's
    /// installer. On iOS, in-app binary installation is not permitted, so
    /// open the releases page in Safari for sideloading instead.
    pub fn start_update(&mut self, info: UpdateInfo) {
        if cfg!(target_os = "ios") {
            match platform::open_url("https://github.com/Qwertyuiop176g/npgorust-Public/releases")
            {
                Ok(()) => self.dismiss(),
                Err(err) => {
                    self.progress = None;
                    self.phase = Phase::Failed(err);
                }
            }
            return;
        }
        if !platform::can_install_packages() {
            self.ready = None;
            self.phase = Phase::NeedsPermission(info);
            return;
        }
        self.start_download(info);
    }

    /// Retry after the user returns from the "install unknown apps" screen.
    /// Uses the already verified package when one exists, so the APK is only
    /// downloaded once.
    pub fn retry_install(&mut self) {
        let Phase::NeedsPermission(info) = self.phase.clone() else {
            return;
        };
        if !platform::can_install_packages() {
            self.phase = Phase::Failed(
                "Allow NPGo to install unknown apps in Settings, then tap Try again.".to_owned(),
            );
            return;
        }
        match self.ready.clone() {
            Some(path) => {
                self.phase = Phase::Ready(info);
                self.spawn_install(path);
            }
            None => self.start_download(info),
        }
    }

    fn start_download(&mut self, info: UpdateInfo) {
        if matches!(self.phase, Phase::Downloading(_)) {
            return;
        }
        self.progress = None;
        self.phase = Phase::Downloading(info.clone());
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        std::thread::spawn(move || {
            let result = download(&info, |percent| {
                let _ = sender.send(Message::Progress(percent));
                platform::wake_ui();
            });
            let _ = sender.send(Message::Downloaded(result));
            platform::wake_ui();
        });
    }

    fn spawn_install(&mut self, path: PathBuf) {
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        std::thread::spawn(move || {
            let result = platform::install_apk(&path.to_string_lossy());
            let _ = sender.send(Message::Installed(result));
            platform::wake_ui();
        });
    }

    /// Close the prompt without changing the installed app. A later download
    /// completion will not reopen the prompt for the same version.
    pub fn dismiss(&mut self) {
        if let Phase::Available(info) = &self.phase {
            self.dismissed = Some(info.version_code);
        }
        self.progress = None;
        self.phase = Phase::Idle;
    }

    /// Surface a local failure (for example an unknown installed version) as if
    /// the checker had reported it.
    pub fn fail(&mut self, message: impl Into<String>) {
        self.progress = None;
        self.phase = Phase::Failed(message.into());
    }

    /// Drain worker messages, coalescing progress to the latest value. Returns
    /// `true` when the phase or the progress value changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some(receiver) = &self.receiver {
            match receiver.try_recv() {
                Ok(Message::Progress(percent)) => {
                    if self.progress != Some(percent) {
                        self.progress = Some(percent);
                        changed = true;
                    }
                }
                Ok(message) => {
                    self.receiver = None;
                    self.apply(message);
                    changed = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.receiver = None;
                    self.progress = None;
                    self.phase = Phase::Failed("The update check stopped unexpectedly.".to_owned());
                    changed = true;
                    break;
                }
            }
        }
        changed
    }

    fn apply(&mut self, message: Message) {
        match message {
            Message::Progress(_) => {}
            Message::Checked(Ok(CheckOutcome::UpToDate)) => {
                self.progress = None;
                self.phase = Phase::UpToDate;
            }
            Message::Checked(Ok(CheckOutcome::Available(info))) => {
                self.progress = None;
                self.phase = if self.dismissed == Some(info.version_code) {
                    Phase::Idle
                } else {
                    Phase::Available(info)
                };
            }
            Message::Checked(Err(err)) => {
                self.progress = None;
                self.phase = Phase::Failed(err);
            }
            Message::Downloaded(Ok(path)) => {
                self.progress = None;
                self.ready = Some(path.clone());
                if let Phase::Downloading(info) = &self.phase {
                    let info = info.clone();
                    if platform::can_install_packages() {
                        self.phase = Phase::Ready(info);
                        self.spawn_install(path);
                    } else {
                        self.phase = Phase::NeedsPermission(info);
                    }
                }
            }
            Message::Downloaded(Err(err)) => {
                self.progress = None;
                self.phase = Phase::Failed(err);
            }
            Message::Installed(Ok(())) => {}
            Message::Installed(Err(err)) => {
                self.phase = Phase::Failed(err);
            }
        }
    }
}

fn check(installed_version_code: u64) -> Result<CheckOutcome, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|err| format!("Cannot create the update client: {err}"))?;
    let manifest: Manifest = client
        .get(MANIFEST_URL)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|err| format!("Cannot reach the update server: {err}"))?
        .json()
        .map_err(|err| format!("The update manifest is not readable: {err}"))?;
    let info = validate(manifest)?;
    if info.version_code <= installed_version_code {
        return Ok(CheckOutcome::UpToDate);
    }
    Ok(CheckOutcome::Available(info))
}

fn validate(manifest: Manifest) -> Result<UpdateInfo, String> {
    if manifest.version_code == 0 {
        return Err("The update manifest has no version code.".to_owned());
    }
    if manifest.version_name.trim().is_empty() {
        return Err("The update manifest has no version name.".to_owned());
    }
    let url = reqwest::Url::parse(manifest.apk.trim())
        .map_err(|_| "The update manifest has an invalid APK URL.".to_owned())?;
    if url.scheme() != "https"
        || url.host_str() != Some(APK_HOST)
        || url.port_or_known_default() != Some(443)
    {
        return Err(format!(
            "The update manifest points outside {APK_HOST}; refusing to download."
        ));
    }
    let sha = manifest.sha256.trim().to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("The update manifest has an invalid SHA-256 checksum.".to_owned());
    }
    if manifest.size > MAX_APK_BYTES {
        return Err("The update package is larger than the supported limit.".to_owned());
    }
    let notes = manifest.notes;
    Ok(UpdateInfo {
        version_code: manifest.version_code,
        version_name: manifest.version_name,
        apk_url: url.to_string(),
        sha256: sha,
        size: manifest.size,
        summary: summarize(&notes),
        notes,
    })
}

/// Read the package in small chunks so the prompt can report progress, then
/// verify it before anything is handed to Android.
fn download(info: &UpdateInfo, mut progress: impl FnMut(u8)) -> Result<PathBuf, String> {
    let directory = platform::cache_dir()
        .ok_or_else(|| "The app cache directory is unavailable.".to_owned())?;
    std::fs::create_dir_all(&directory)
        .map_err(|err| format!("Cannot prepare the update cache: {err}"))?;
    // Only one downloaded package is ever useful; clear leftovers first.
    if let Ok(entries) = std::fs::read_dir(&directory) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("npgo-update-") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|err| format!("Cannot create the download client: {err}"))?;
    let mut response = client
        .get(&info.apk_url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|err| format!("Cannot download the update: {err}"))?;
    if let Some(length) = response.content_length() {
        if length > MAX_APK_BYTES {
            return Err("The update package is larger than the supported limit.".to_owned());
        }
    }
    let total = response
        .content_length()
        .filter(|length| *length > 0)
        .or((info.size > 0).then_some(info.size));
    let mut bytes = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut buffer = [0u8; 64 * 1024];
    let mut received: u64 = 0;
    let mut last_percent = 0u8;
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|err| format!("The update download was interrupted: {err}"))?;
        if read == 0 {
            break;
        }
        received += read as u64;
        if received > MAX_APK_BYTES {
            return Err("The update package is larger than the supported limit.".to_owned());
        }
        bytes.extend_from_slice(&buffer[..read]);
        if let Some(total) = total {
            // Leave 100% for the verified hand-off, so a full bar never sits
            // there while the checksum or file write is still running.
            let percent = ((received * 100) / total.max(1)).min(99) as u8;
            if percent > last_percent {
                last_percent = percent;
                progress(percent);
            }
        }
    }

    let digest = Sha256::digest(&bytes);
    let actual: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    if actual != info.sha256 {
        return Err(
            "The downloaded package failed its checksum; nothing was installed.".to_owned(),
        );
    }
    if info.size != 0 && bytes.len() as u64 != info.size {
        return Err(
            "The downloaded package has an unexpected size; nothing was installed.".to_owned(),
        );
    }

    let path = directory.join(format!("npgo-update-{}.apk", info.version_code));
    std::fs::write(&path, &bytes)
        .map_err(|err| format!("Cannot save the update package: {err}"))?;
    Ok(path)
}

/// First three meaningful release-note lines. Headings, blank lines and code
/// fences are skipped; bullet markers are removed. Bullets win over prose, and
/// the appended `SHA-256:` trailer never substitutes for the actual changes.
pub fn summarize(notes: &str) -> String {
    let mut bullets = Vec::new();
    let mut prose = Vec::new();
    for raw in notes.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("```") {
            continue;
        }
        let bullet = line.starts_with("- ") || line.starts_with("* ") || line.starts_with("+ ");
        let clean = if bullet { line[2..].trim() } else { line };
        if clean.is_empty() || clean.to_ascii_lowercase().starts_with("sha-256:") {
            continue;
        }
        if bullet {
            bullets.push(clean.to_owned());
        } else {
            prose.push(clean.to_owned());
        }
    }
    let mut chosen = if bullets.is_empty() { prose } else { bullets };
    chosen.truncate(3);
    chosen.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_check_runs_once_per_interval() {
        let now = 1_800_000_000;
        assert!(Updater::should_auto_check(0, now), "first launch checks");
        assert!(Updater::should_auto_check(now - CHECK_INTERVAL_SECS, now));
        assert!(!Updater::should_auto_check(now - 60, now));
        assert!(
            Updater::should_auto_check(now + 60, now),
            "clock moved back"
        );
    }

    #[test]
    fn notes_are_reduced_to_three_bullets() {
        let notes =
            "# NPGo 2.2.1\n\n- First change\n- Second change\n- Third change\n- Fourth change\n";
        assert_eq!(
            summarize(notes),
            "First change\nSecond change\nThird change"
        );
    }

    #[test]
    fn notes_fall_back_to_prose_without_bullets() {
        let notes = "# Update\n\nFixed the timetable.\nAdded themes.\n";
        assert_eq!(summarize(notes), "Fixed the timetable.\nAdded themes.");
        assert_eq!(summarize(""), "");
    }

    #[test]
    fn one_or_two_bullets_still_win_over_the_checksum_trailer() {
        let notes = "## NPGo Rust 2.5.8\n\n\
                     - **Medical certificate form:** live screen aggregate.\n\
                     - No other user-facing changes.\n\n\
                     SHA-256: `7b1c1e915b843631ac0d150428c37015d9c69055116c44c7cb00fe1ae9292ccc`";
        assert_eq!(
            summarize(notes),
            "**Medical certificate form:** live screen aggregate.\nNo other user-facing changes."
        );
        // A checksum-only release note must not show a meaningless summary.
        assert_eq!(
            summarize(
                "SHA-256: `7b1c1e915b843631ac0d150428c37015d9c69055116c44c7cb00fe1ae9292ccc`"
            ),
            ""
        );
    }

    #[test]
    fn progress_messages_are_coalesced_to_the_latest_percent() {
        let sha = "c".repeat(64);
        let info = validate(manifest("https://npgo.araara.cc/apk/app.apk", &sha)).unwrap();
        let mut updater = Updater {
            phase: Phase::Downloading(info),
            ..Default::default()
        };
        let (sender, receiver) = mpsc::channel();
        updater.receiver = Some(receiver);

        sender.send(Message::Progress(12)).unwrap();
        sender.send(Message::Progress(48)).unwrap();
        assert!(updater.poll());
        assert_eq!(updater.progress(), Some(48));
        assert!(matches!(updater.phase, Phase::Downloading(_)));

        sender
            .send(Message::Downloaded(Err("offline".to_owned())))
            .unwrap();
        assert!(updater.poll());
        assert_eq!(updater.progress(), None);
        assert_eq!(updater.phase(), &Phase::Failed("offline".to_owned()));
    }

    #[test]
    fn a_dropped_worker_clears_progress_and_reports_failure() {
        let mut updater = Updater::default();
        let (sender, receiver) = mpsc::channel::<Message>();
        updater.receiver = Some(receiver);
        drop(sender);

        assert!(updater.poll());
        assert_eq!(updater.progress(), None);
        assert!(matches!(updater.phase, Phase::Failed(_)));
    }

    fn manifest(apk: &str, sha: &str) -> Manifest {
        Manifest {
            version_code: 16_908_801,
            version_name: "2.2.1".to_owned(),
            apk: apk.to_owned(),
            sha256: sha.to_owned(),
            size: 8_000_000,
            notes: "- One\n- Two\n- Three".to_owned(),
        }
    }

    #[test]
    fn only_https_apks_on_the_release_host_are_accepted() {
        let sha = "a".repeat(64);
        assert!(validate(manifest("https://npgo.araara.cc/apk/app.apk", &sha)).is_ok());
        assert!(validate(manifest("http://npgo.araara.cc/apk/app.apk", &sha)).is_err());
        assert!(validate(manifest("https://evil.example/app.apk", &sha)).is_err());
        assert!(validate(manifest("https://npgo.araara.cc/apk/app.apk", "abc")).is_err());
    }

    #[test]
    fn validated_manifest_becomes_update_info() {
        let sha = "b".repeat(64);
        let info = validate(manifest("https://npgo.araara.cc/apk/app.apk", &sha)).unwrap();
        assert_eq!(info.version_code, 16_908_801);
        assert_eq!(info.summary, "One\nTwo\nThree");
    }
}
