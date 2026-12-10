//! Async boundary: a worker thread owns a Tokio current-thread runtime and the
//! core `ApiClient`. The UI sends typed operations to core wrappers and drains
//! typed replies through `std::sync::mpsc`. Requests are made only for a live
//! signed-in session.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

pub use apprewrite_api::{UiError as LiveError, UiErrorKind as LiveErrorKind};
use apprewrite_core::SsoFlow;
use apprewrite_core::api::{ApiClient, HomeRefresh};
use apprewrite_core::model::{
    AttendanceInfoOutput, CardInfo, ClassDetails, ClassInfo, ExamResults, ModuleAttendance,
    ModuleListEntry, NotificationDetails, NotificationListEntry, OutstandingBalance,
    QuickPollResponse, StudentNotificationReminder, StudentTests, TermPeriodInfo, UserInfo,
};
use serde_json::{Map, Value};

pub const SSO_BEGIN_LABEL: &str = "Begin Microsoft sign-in";
pub const SSO_FINISH_LABEL: &str = "Complete Microsoft sign-in";
pub const ADOPT_WEB_SESSION_LABEL: &str = "Adopt NPGo web session";
pub const SIGN_OUT_LABEL: &str = "Sign out of server session";
/// Anonymous mint of the NPGo SAML entry URL for the automatic refresh. Kept
/// out of the status line: it is an internal step of a refresh in progress.
pub const LOGIN_URL_LABEL: &str = "Login URL";
/// Cheap idle-health ping label. Kept separate from user-visible calls so its
/// success never overwrites the status line and its failure never raises a
/// banner.
pub const SESSION_HEALTH_LABEL: &str = "Session health";
/// Requests made for a saved account other than the active one. They run on a
/// throwaway client and their replies are routed by id, never by these labels.

/// Operations that delegate entirely to a typed `apprewrite-core` wrapper. The app
/// never interprets a server JSON field for these.
#[derive(Debug)]
pub enum TypedOp {
    UserSchedule,
    /// The captured student Home refresh (finish rule, card info, reminder).
    HomeRefresh,
    ModuleList,
    TermPeriod,
    ModuleAttendance {
        module_id: String,
        percent_value: i64,
    },
    /// The same attendance list, read only for Home's check-in statuses so a
    /// manual Home refresh never replaces the Modules screen's rows.
    HomeModuleStatus {
        module_id: String,
    },
    CardInfo,
    Notifications {
        max: i64,
    },
    NotificationBlock,
    NotificationDetail {
        id: i64,
    },
    ExamResults {
        career: String,
    },
    Balance,
    Mc(Box<crate::mc::Request>),
    /// Retained for protocol parity; only tests construct this old operation.
    #[allow(dead_code)]
    HomeReminder,
    ToggleBiometrics {
        device_id: String,
        enable: bool,
    },
    /// Legacy protocol operation with no current producer.
    #[allow(dead_code)]
    UserInfo,
    /// Development import validation: roles + roleful Home schedule, not the
    /// unusable Common.UserInfo block aggregate.
    ImportSession,
    AttendanceInfo {
        token: String,
        redirect: i64,
    },
    /// One scanned class's details plus the authoritative module attendance
    /// rows, fetched on the worker so the UI never reuses Modules-screen state.
    AttendanceSummary {
        class_key: String,
    },
    /// Teacher contact for one live timetable class, keyed by its `UiClass.key`
    /// (the ClassInfo primary key).
    ClassDetails {
        key: String,
    },
    /// CT/Exam release flags and rows for the unified Timetable panel.
    TimetableTests,
    /// OAL classes for the main week board. Fetched independently so a failure
    /// or delay never affects the normal IPL schedule.
    OalClasses,
    /// Idle health ping: `GET moduleservices/roles`. Cheap and role-bearing;
    /// never a Home refresh.
    SessionRoles,
    /// Experimental automatic-refresh entry point: mint the SAML login URL so
    /// the headless WebView can skip the NPGo SPA boot and its click. Anonymous:
    /// the worker never uses the (possibly expired) session client for it.
    LoginUrl,
    UpdateAttendanceRemarks {
        id: String,
        remarks: String,
    },
    AcknowledgeNotification {
        id: i64,
    },
    SubmitQuickPoll {
        id: i64,
        responses: Vec<QuickPollResponse>,
    },
}

#[derive(Debug)]
pub enum TypedValue {
    UserSchedule(Vec<ClassInfo>),
    ModuleList(Vec<ModuleListEntry>),
    TermPeriod(TermPeriodInfo),
    ModuleAttendance(String, ModuleAttendance),
    HomeModuleStatus(String, ModuleAttendance),
    CardInfo(CardInfo),
    Notifications(Vec<NotificationListEntry>),
    NotificationBlock(bool),
    NotificationDetail(i64, NotificationDetails),
    ExamResults(ExamResults),
    Balance(OutstandingBalance),
    Mc(Box<crate::mc::Response>),
    HomeReminder(StudentNotificationReminder),
    HomeRefresh(HomeRefresh),
    /// Legacy protocol payload with no current producer.
    #[allow(dead_code)]
    UserInfo(UserInfo),
    AttendanceInfo(Option<AttendanceInfoOutput>),
    AttendanceSummary {
        class_key: String,
        details: ClassDetails,
        attendance: ModuleAttendance,
    },
    AttendanceRemarkSaved {
        id: String,
        remarks: String,
    },
    ClassDetails {
        key: String,
        details: ClassDetails,
    },
    TimetableTests(StudentTests),
    OalClasses(Vec<ClassInfo>),
    SessionRoles(SessionRoles),
    /// Absolute SAML entry URL (`/Users/SAMLLogin.aspx?OriginalURL=…`). The
    /// query is an encrypted return target; it is never logged.
    LoginUrl(String),
    ActionDone,
}

/// Normalised `GET moduleservices/roles` result. The live endpoint returns an
/// opaque comma-separated `rolesInfo` string (the app cannot map those keys to
/// names without core's private role table), while some deployments return an
/// explicit list of role records. `roles` holds every identifier; `names` holds
/// readable names only when the server supplied them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionRoles {
    pub roles: Vec<String>,
    pub names: Vec<String>,
}

impl SessionRoles {
    /// An empty role set is the verified stale-session signal. When the server
    /// named the roles, a set without the Student role is also expired; opaque
    /// role keys are left to the non-empty check rather than guessed.
    pub fn is_expired(&self) -> bool {
        if self.roles.is_empty() {
            return true;
        }
        if self.names.is_empty() {
            return false;
        }
        !self.names.iter().any(|name| {
            let name = name.trim().to_ascii_lowercase();
            name == "student" || name == "students"
        })
    }
}

/// Normalise the roles envelope once, at the worker boundary. Values are never
/// logged; only counts reach the event log.
fn parse_session_roles(value: &Value) -> SessionRoles {
    let body = value.get("data").unwrap_or(value);
    let mut roles = Vec::new();
    let mut names = Vec::new();
    if let Some(info) = body.get("rolesInfo").and_then(Value::as_str) {
        roles.extend(
            info.split(',')
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .map(str::to_owned),
        );
    }
    for key in ["List", "list", "Roles", "roles"] {
        if let Some(items) = body.get(key) {
            collect_role_names(items, &mut names);
        }
    }
    collect_role_names(body, &mut names);
    if roles.is_empty() && !names.is_empty() {
        roles.clone_from(&names);
    }
    SessionRoles { roles, names }
}

fn collect_role_names(value: &Value, names: &mut Vec<String>) {
    let mut push = |candidate: Option<&Value>| {
        if let Some(name) = candidate.and_then(Value::as_str) {
            let name = name.trim();
            if !name.is_empty() {
                names.push(name.to_owned());
            }
        }
    };
    match value {
        Value::Array(items) => {
            for item in items {
                if item.is_string() {
                    push(Some(item));
                } else {
                    push(item.get("Name").or_else(|| item.get("name")));
                }
            }
        }
        Value::Object(map) => {
            if let Some(record) = map.get("Name").or_else(|| map.get("name")) {
                push(Some(record));
            }
        }
        _ => {}
    }
}

/// Server-brokered SSO operations. The app never sees an OAuth token: core
/// owns the exchange and the raw callback query is passed through untouched.
#[derive(Clone, PartialEq, Eq)]
pub enum SsoOp {
    /// The base URL comes from the editable session, so SSO authenticates
    /// against the same host as manual import and later typed calls.
    BeginSso { base: String },
    /// `query` is the exact raw callback query (empty when the WebView
    /// authenticated via cookies and returned no query). `cookies` is the
    /// WebView cookie header, empty for deep links and manual paste.
    FinishSso { query: String, cookies: String },
    /// The WebView completed "Login with email" on the NPGo site. `cookies` is
    /// its exact authenticated header; there is no authorization code to
    /// exchange, so this leg only adopts the header on a fresh client. `name`
    /// is display metadata read from the dashboard, never sent to the server.
    AdoptWebSession { cookies: String, name: String },
}

/// Cookie headers and callback queries are credentials: never printed.
impl std::fmt::Debug for SsoOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::accounts::redacted;
        match self {
            Self::BeginSso { base } => f.debug_struct("BeginSso").field("base", base).finish(),
            Self::FinishSso { query, cookies } => f
                .debug_struct("FinishSso")
                .field("query", &redacted(query))
                .field("cookies", &redacted(cookies))
                .finish(),
            Self::AdoptWebSession { cookies, name } => f
                .debug_struct("AdoptWebSession")
                .field("cookies", &redacted(cookies))
                .field("name", name)
                .finish(),
        }
    }
}

#[derive(Debug)]
pub enum SsoReply {
    SsoStarted(SsoFlow),
    SsoFinished(UserInfo),
    /// Web-session adoption succeeded; same native login effect as
    /// `SsoFinished`, with a distinct message for the login screen.
    WebSessionAdopted(UserInfo),
}

#[derive(Debug)]
pub enum ReplyPayload {
    /// RAW ESCAPE HATCH: only for actions with no typed core wrapper yet
    /// (manifest check, biometric toggle). Never used for DTO parsing.
    Raw(Value),
    Typed(Box<TypedValue>),
    Sso(SsoReply),
    /// Server session teardown finished. Carries no data: the app must not
    /// re-enter live mode or touch `live_data` when it arrives.
    LoggedOut,
}

enum Command {
    Configure {
        base: String,
        cookie: String,
        csrf: String,
    },
    Raw {
        id: u64,
        label: String,
        action: String,
        kind: RawKind,
        inputs: Value,
        variables: Map<String, Value>,
    },
    Typed {
        id: u64,
        label: String,
        op: TypedOp,
    },
    Sso {
        id: u64,
        label: String,
        op: SsoOp,
    },
    /// Drop the in-flight SSO client without a reply (logout / replacement).
    CancelSso,
    /// Revoke the live server session, then drop the authenticated client.
    Logout {
        id: u64,
        label: String,
    },
}

/// Cookie headers and CSRF tokens are never printed.
impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::accounts::redacted;
        match self {
            Self::Configure { base, cookie, csrf } => f
                .debug_struct("Configure")
                .field("base", base)
                .field("cookie", &redacted(cookie))
                .field("csrf", &redacted(csrf))
                .finish(),
            Self::Raw {
                id,
                label,
                action,
                kind,
                ..
            } => f
                .debug_struct("Raw")
                .field("id", id)
                .field("label", label)
                .field("action", action)
                .field("kind", kind)
                .finish_non_exhaustive(),
            Self::Typed { id, label, op } => f
                .debug_struct("Typed")
                .field("id", id)
                .field("label", label)
                .field("op", op)
                .finish(),
            Self::Sso { id, label, op } => f
                .debug_struct("Sso")
                .field("id", id)
                .field("label", label)
                .field("op", op)
                .finish(),
            Self::CancelSso => f.write_str("CancelSso"),
            Self::Logout { id, label } => f
                .debug_struct("Logout")
                .field("id", id)
                .field("label", label)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawKind {
    /// Retained for protocol parity; only tests construct this raw kind.
    #[allow(dead_code)]
    Server,
    /// Legacy raw kind with no current producer.
    #[allow(dead_code)]
    Data,
    Manifest,
}

#[derive(Debug)]
pub struct Reply {
    pub id: u64,
    pub label: String,
    pub result: Result<ReplyPayload, LiveError>,
}

pub struct Worker {
    tx: Sender<Command>,
    rx: Receiver<Reply>,
    next_id: u64,
    labels: HashMap<u64, String>,
    /// Kept so tests can inject fake core replies without a network call.
    #[cfg(test)]
    reply_tx: Sender<Reply>,
    #[cfg(test)]
    commands: Option<Receiver<Command>>,
}

impl Worker {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = channel::<Command>();
        let (reply_tx, reply_rx) = channel::<Reply>();
        let worker_reply_tx = reply_tx.clone();
        std::thread::Builder::new()
            .name("apprewrite-live-worker".to_owned())
            .spawn(move || run(cmd_rx, worker_reply_tx))
            .expect("spawn live worker");
        Self {
            tx: cmd_tx,
            rx: reply_rx,
            next_id: 1,
            labels: HashMap::new(),
            #[cfg(test)]
            reply_tx,
            #[cfg(test)]
            commands: None,
        }
    }

    /// No worker thread and no network: commands accumulate for inspection and
    /// replies are injected explicitly by tests.
    #[cfg(test)]
    pub fn new_recording() -> Self {
        let (cmd_tx, cmd_rx) = channel::<Command>();
        let (reply_tx, reply_rx) = channel::<Reply>();
        Self {
            tx: cmd_tx,
            rx: reply_rx,
            next_id: 1,
            labels: HashMap::new(),
            reply_tx,
            commands: Some(cmd_rx),
        }
    }

    #[cfg(test)]
    pub fn inject(&self, reply: Reply) {
        let _ = self.reply_tx.send(reply);
    }

    #[cfg(test)]
    pub fn take_sso_ops(&self) -> Vec<SsoOp> {
        self.commands
            .as_ref()
            .into_iter()
            .flat_map(|rx| rx.try_iter())
            .filter_map(|command| match command {
                Command::Sso { op, .. } => Some(op),
                _ => None,
            })
            .collect()
    }

    /// Test seam: drain and report queued typed-op labels (no network). Used
    /// to assert that Home calls are dispatched after session adoption.
    #[cfg(test)]
    pub fn take_typed_labels(&self) -> Vec<String> {
        self.commands
            .as_ref()
            .into_iter()
            .flat_map(|rx| rx.try_iter())
            .filter_map(|command| match command {
                Command::Typed { label, .. } => Some(label),
                _ => None,
            })
            .collect()
    }

    /// Test seam: drain and report queued sign-out commands (no network).
    #[cfg(test)]
    pub fn take_logout_ops(&self) -> Vec<String> {
        self.commands
            .as_ref()
            .into_iter()
            .flat_map(|rx| rx.try_iter())
            .filter_map(|command| match command {
                Command::Logout { label, .. } => Some(label),
                _ => None,
            })
            .collect()
    }

    pub fn configure(&mut self, base: &str, cookie: &str, csrf: &str) {
        let _ = self.tx.send(Command::Configure {
            base: base.trim().to_owned(),
            cookie: cookie.trim().to_owned(),
            csrf: csrf.trim().to_owned(),
        });
    }

    /// Typed operation: core owns protocol and DTO interpretation.
    pub fn typed(&mut self, op: TypedOp, label: impl Into<String>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let label = label.into();
        self.labels.insert(id, label.clone());
        let _ = self.tx.send(Command::Typed { id, label, op });
        id
    }

    /// SSO operations share one worker-owned `ApiClient` between begin and
    /// finish so the cookie jar survives the browser round-trip.
    pub fn sso(&mut self, op: SsoOp, label: impl Into<String>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let label = label.into();
        self.labels.insert(id, label.clone());
        let _ = self.tx.send(Command::Sso { id, label, op });
        id
    }

    pub fn cancel_sso(&mut self) {
        let _ = self.tx.send(Command::CancelSso);
    }

    /// Ask the worker to revoke the server session and drop its client. The
    /// reply is report-only: local sign-out never waits for it.
    pub fn logout(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let label = SIGN_OUT_LABEL.to_owned();
        self.labels.insert(id, label.clone());
        let _ = self.tx.send(Command::Logout { id, label });
        id
    }

    /// RAW ESCAPE HATCH for actions without a core typed wrapper.
    pub fn raw(
        &mut self,
        action: &str,
        kind: RawKind,
        label: impl Into<String>,
        inputs: Value,
        variables: Map<String, Value>,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let label = label.into();
        self.labels.insert(id, label.clone());
        let _ = self.tx.send(Command::Raw {
            id,
            label,
            action: action.to_owned(),
            kind,
            inputs,
            variables,
        });
        id
    }

    pub fn poll(&mut self) -> Vec<Reply> {
        let mut out = Vec::new();
        while let Ok(reply) = self.rx.try_recv() {
            self.labels.remove(&reply.id);
            out.push(reply);
        }
        out
    }
}

/// Select the API base for an owned, already-sent command. Empty or
/// whitespace-only means production, matching manual session import.
/// The returned base borrows from the command, so the worker keeps no second
/// copy of the session's base URL.
fn base_or_production(base: &str) -> &str {
    let base = base.trim();
    if base.is_empty() {
        apprewrite_core::PRODUCTION_BASE
    } else {
        base
    }
}

fn run(commands: Receiver<Command>, replies: Sender<Reply>) {
    // Typed/raw calls are spawned as tasks so one slow request cannot block
    // the command loop; a current-thread runtime would queue them until the
    // next `block_on`.
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log::error!("cannot start Tokio runtime: {e}");
            return;
        }
    };
    let mut client: Option<ApiClient> = None;
    // The single client used for begin → finish. Dropped on error/cancel.
    let mut sso_client: Option<ApiClient> = None;
    // Base for a fresh exchange when a manual callback arrives without a minted
    // flow (the web-login button deliberately does not call `begin_sso`).
    let mut session_base = apprewrite_core::PRODUCTION_BASE.to_owned();

    while let Ok(command) = commands.recv() {
        let reply = match command {
            Command::Configure { base, cookie, csrf } => {
                // A manual session replaces any in-flight SSO attempt.
                sso_client = None;
                session_base = base_or_production(&base).to_owned();
                let base = base_or_production(&base);
                let result = if cookie.is_empty() {
                    ApiClient::new(base)
                } else {
                    let csrf = if csrf.is_empty() { None } else { Some(csrf) };
                    ApiClient::with_session(base, cookie, csrf)
                };
                match result {
                    Ok(c) => {
                        client = Some(c);
                        None
                    }
                    Err(e) => Some(Reply {
                        id: 0,
                        label: "Configure live client".to_owned(),
                        result: Err(LiveError::from_core(e)),
                    }),
                }
            }
            Command::Raw {
                id,
                label,
                action,
                kind,
                inputs,
                variables,
            } => {
                // Read-only calls run as tasks, never via `block_on` on the
                // command loop. A slow (or hung) Home request therefore cannot
                // stall the next request or keep the worker from replying.
                let reply_tx = replies.clone();
                let target_client = match (&client, &kind) {
                    (Some(c), _) => Ok(c.clone()),
                    (None, RawKind::Manifest) => {
                        ApiClient::new(&session_base).map_err(LiveError::from_core)
                    }
                    (None, _) => Err(LiveError::disabled()),
                };
                match target_client {
                    Err(err) => Some(Reply {
                        id,
                        label,
                        result: Err(err),
                    }),
                    Ok(c) => {
                        runtime.spawn(async move {
                            let result = async {
                                let value = match kind {
                                    RawKind::Server => c.server_action(&action, inputs).await,
                                    RawKind::Data => c.data_action(&action, variables).await,
                                    RawKind::Manifest => c.fetch_manifest().await,
                                }?;
                                Ok(ReplyPayload::Raw(value))
                            }
                            .await
                            .map_err(LiveError::from_core);
                            let _ = reply_tx.send(Reply { id, label, result });
                        });
                        None
                    }
                }
            }
            Command::Typed { id, label, op } => {
                // Same non-blocking dispatch for typed calls: core enforces a
                // bounded per-request timeout, and the worker stays responsive
                // while one is outstanding. The SAML entry URL is minted on a
                // fresh anonymous client: a launch refresh runs before any
                // session client exists and the expired jar must not be reused.
                let client = if matches!(&op, TypedOp::LoginUrl) {
                    ApiClient::new(apprewrite_core::PRODUCTION_BASE).map(Some)
                } else {
                    Ok(client.clone())
                };
                let reply_tx = replies.clone();
                match client {
                    Err(err) => Some(Reply {
                        id,
                        label,
                        result: Err(LiveError::from_core(err)),
                    }),
                    Ok(None) => Some(Reply {
                        id,
                        label,
                        result: Err(LiveError::disabled()),
                    }),
                    Ok(Some(c)) => {
                        runtime.spawn(async move {
                            let mc = label == crate::mc::LABEL;
                            let result = execute_typed(&c, op)
                                .await
                                .map(|value| ReplyPayload::Typed(Box::new(value)))
                                .map_err(LiveError::from_core);
                            let _ = reply_tx.send(Reply { id, label, result });
                            if mc {
                                apprewrite_platform::wake_ui();
                            }
                        });
                        None
                    }
                }
            }
            Command::Sso { id, label, op } => {
                let result = match op {
                    SsoOp::BeginSso { base } => {
                        // A fresh attempt supersedes an older one.
                        sso_client = None;
                        match ApiClient::new(base_or_production(&base)) {
                            Err(err) => Err(LiveError::from_core(err)),
                            Ok(mut candidate) => {
                                match runtime.block_on(
                                    candidate.begin_sso(apprewrite_platform::SSO_CALLBACK_PACKAGE),
                                ) {
                                    Ok(flow) => {
                                        sso_client = Some(candidate);
                                        Ok(ReplyPayload::Sso(SsoReply::SsoStarted(flow)))
                                    }
                                    // `candidate` is dropped here: no half-open flow is kept.
                                    Err(err) => Err(LiveError::from_core(err)),
                                }
                            }
                        }
                    }
                    SsoOp::FinishSso { query, cookies } => {
                        // A manual callback paste can arrive with no minted
                        // flow now that the web-login button skips `begin_sso`;
                        // a fresh client is enough for the token exchange.
                        let candidate = match sso_client.take() {
                            Some(candidate) => Ok(candidate),
                            None => ApiClient::new(&session_base),
                        };
                        match candidate {
                            Err(err) => Err(LiveError::from_core(err)),
                            Ok(mut candidate) => {
                                // Both shapes use the same client: the WebView
                                // cookie header (if any) stays with the jar that
                                // ActionDoLoginMobile populates.
                                let result = if query.is_empty() {
                                    runtime
                                        .block_on(candidate.finish_sso_with_cookie_header(&cookies))
                                } else {
                                    if !cookies.is_empty() {
                                        candidate.set_cookie_header(cookies);
                                    }
                                    runtime.block_on(candidate.finish_sso(&query))
                                };
                                match result {
                                    Ok(info) => {
                                        // Same client (and therefore same cookie
                                        // jar) becomes the session owner.
                                        client = Some(candidate);
                                        Ok(ReplyPayload::Sso(SsoReply::SsoFinished(info)))
                                    }
                                    Err(err) => Err(LiveError::from_core(err)),
                                }
                            }
                        }
                    }
                    SsoOp::AdoptWebSession { cookies, name } => {
                        // The WebView already owns the authenticated session:
                        // no GetToken, no DoLoginMobile. Build a client from the
                        // exact cookie header (CSRF from `crf=`), adopt it with
                        // the dashboard name, and keep it as the session owner.
                        match ApiClient::new(&session_base) {
                            Err(err) => Err(LiveError::from_core(err)),
                            Ok(mut candidate) => {
                                match runtime.block_on(
                                    candidate.adopt_web_session_with_name(&cookies, &name),
                                ) {
                                    Ok(info) => {
                                        sso_client = None;
                                        client = Some(candidate);
                                        Ok(ReplyPayload::Sso(SsoReply::WebSessionAdopted(info)))
                                    }
                                    Err(err) => Err(LiveError::from_core(err)),
                                }
                            }
                        }
                    }
                };
                Some(Reply { id, label, result })
            }
            Command::CancelSso => {
                sso_client = None;
                None
            }
            Command::Logout { id, label } => {
                // Take the session client out of the worker. Whether core's
                // logout succeeds or fails, the client is dropped below, so
                // no later typed/raw call can reuse the signed-out session.
                let taken = client.take();
                let result = match &taken {
                    Some(c) => runtime
                        .block_on(c.logout())
                        .map(|()| ReplyPayload::LoggedOut)
                        .map_err(LiveError::from_core),
                    // Nothing to revoke (e.g. no active session).
                    None => Ok(ReplyPayload::LoggedOut),
                };
                drop(taken);
                Some(Reply { id, label, result })
            }
        };
        if let Some(reply) = reply
            && replies.send(reply).is_err()
        {
            break;
        }
    }
}

async fn execute_typed(c: &ApiClient, op: TypedOp) -> apprewrite_core::Result<TypedValue> {
    Ok(match op {
        TypedOp::UserSchedule => TypedValue::UserSchedule(c.user_schedule().await?),
        TypedOp::HomeRefresh => TypedValue::HomeRefresh(c.home_refresh().await?),
        TypedOp::ModuleList => TypedValue::ModuleList(c.module_list().await?),
        TypedOp::TermPeriod => TypedValue::TermPeriod(c.term_period().await?),
        TypedOp::ModuleAttendance {
            module_id,
            percent_value,
        } => {
            let attendance = c.module_attendance(&module_id, percent_value).await?;
            TypedValue::ModuleAttendance(module_id, attendance)
        }
        TypedOp::HomeModuleStatus { module_id } => {
            let attendance = c.module_attendance(&module_id, 0).await?;
            TypedValue::HomeModuleStatus(module_id, attendance)
        }
        TypedOp::CardInfo => TypedValue::CardInfo(c.card_info().await?),
        TypedOp::Notifications { max } => TypedValue::Notifications(c.notifications(max).await?),
        TypedOp::NotificationBlock => TypedValue::NotificationBlock(c.is_student_blocked().await?),
        TypedOp::NotificationDetail { id } => {
            let detail = c.notification_details(id).await?;
            TypedValue::NotificationDetail(id, detail)
        }
        TypedOp::ExamResults { career } => TypedValue::ExamResults(c.exam_results(&career).await?),
        TypedOp::Balance => TypedValue::Balance(c.outstanding_balance().await?),
        TypedOp::Mc(op) => TypedValue::Mc(Box::new(crate::mc::execute(c, *op).await?)),
        TypedOp::HomeReminder => TypedValue::HomeReminder(c.home_unread_reminder().await?),
        TypedOp::ToggleBiometrics { device_id, enable } => {
            c.toggle_biometrics(&device_id, enable).await?;
            TypedValue::ActionDone
        }
        TypedOp::UserInfo => TypedValue::UserInfo(c.user_info().await?),
        TypedOp::ImportSession => {
            c.fetch_roles().await?;
            TypedValue::HomeRefresh(c.home_refresh().await?)
        }
        TypedOp::AttendanceInfo { token, redirect } => {
            TypedValue::AttendanceInfo(Some(c.attendance_info(&token, redirect).await?))
        }
        TypedOp::AttendanceSummary { class_key } => {
            let details = c.class_details(&class_key).await?;
            if details.module_id.trim().is_empty() {
                return Err(apprewrite_core::Error::Unverified(
                    "attendance summary: ClassDetails returned no ModuleId".into(),
                ));
            }
            let attendance = c.module_attendance(&details.module_id, 0).await?;
            TypedValue::AttendanceSummary {
                class_key,
                details,
                attendance,
            }
        }
        TypedOp::ClassDetails { key } => {
            let mut details = c.class_details(&key).await?;
            if details.staff_info.is_empty() && !details.module_id.trim().is_empty() {
                // ClassDetails2 declares StaffInfo but omits it live; the
                // StaffDetail widget owns the actual staff lookup.
                details.staff_info = c.class_staff(&key, &details.module_id).await?;
            }
            TypedValue::ClassDetails { key, details }
        }
        TypedOp::TimetableTests => TypedValue::TimetableTests(c.student_tests().await?),
        TypedOp::OalClasses => TypedValue::OalClasses(c.oal_classes().await?),
        TypedOp::SessionRoles => {
            TypedValue::SessionRoles(parse_session_roles(&c.fetch_roles().await?))
        }
        // Runs on the anonymous client built for this op (see `Command::Typed`).
        TypedOp::LoginUrl => TypedValue::LoginUrl(
            c.unified_login_url(apprewrite_core::PRODUCTION_BASE)
                .await?,
        ),
        TypedOp::UpdateAttendanceRemarks { id, remarks } => {
            c.update_attendance_remarks(&id, &remarks).await?;
            TypedValue::AttendanceRemarkSaved { id, remarks }
        }
        TypedOp::AcknowledgeNotification { id } => {
            c.acknowledge_notification(id).await?;
            TypedValue::ActionDone
        }
        TypedOp::SubmitQuickPoll { id, responses } => {
            c.submit_quick_poll(id, responses).await?;
            TypedValue::ActionDone
        }
    })
}

impl Default for Worker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_error_is_configured() {
        assert_eq!(LiveError::disabled().kind, LiveErrorKind::Config);
    }

    #[test]
    fn sso_uses_original_callback_but_keeps_port_deep_links() {
        assert_eq!(apprewrite_platform::SSO_CALLBACK_PACKAGE, "sg.edu.np.npgo");
        assert_eq!(apprewrite_platform::SSO_PACKAGE, "com.apprewrite.npgo");
    }

    #[test]
    fn begin_sso_base_falls_back_to_production_when_empty() {
        assert_eq!(base_or_production(""), apprewrite_core::PRODUCTION_BASE);
        assert_eq!(base_or_production("   "), apprewrite_core::PRODUCTION_BASE);
    }

    #[test]
    fn begin_sso_base_keeps_the_session_base() {
        assert_eq!(
            base_or_production("  https://sso.test/NPGo/  "),
            "https://sso.test/NPGo/"
        );
    }

    /// A slow Home request must not hold the command loop: the second request
    /// is dispatched and answered while the first one is still in flight.
    #[test]
    fn a_slow_request_does_not_block_the_next_one() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread::spawn(move || {
                            let mut buffer = [0u8; 4096];
                            let _ = stream.read(&mut buffer);
                            let request = String::from_utf8_lossy(&buffer);
                            let slow = request.contains("ActionGetUserSchedule");
                            if slow {
                                thread::sleep(Duration::from_millis(600));
                            }
                            let body = if slow {
                                r#"{"data":{"List":[]}}"#
                            } else {
                                r#"{"data":{"NotificationRecord":{}}}"#
                            };
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(response.as_bytes());
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });

        let mut worker = Worker::new();
        worker.configure(&format!("http://{address}/NPGo/"), "", "");
        worker.typed(TypedOp::UserSchedule, "slow");
        worker.typed(TypedOp::HomeReminder, "fast");

        let start = Instant::now();
        let fast = loop {
            if let Some(reply) = worker
                .poll()
                .into_iter()
                .find(|reply| reply.label == "fast")
            {
                break reply;
            }
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "fast reply never came"
            );
            thread::sleep(Duration::from_millis(5));
        };
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "a stalled call blocked the worker for {:?}",
            start.elapsed()
        );
        assert!(
            fast.result.is_ok(),
            "unexpected fast reply: {:?}",
            fast.result
        );
        assert!(matches!(
            fast.result.unwrap(),
            ReplyPayload::Typed(value) if matches!(&*value, TypedValue::HomeReminder(_))
        ));
    }
}
