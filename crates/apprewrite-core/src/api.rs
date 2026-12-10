//! Typed screen-service client. Paths and `apiVersion` tokens come from the
//! generated catalogue; `viewName` normally does too. Explicit caller
//! overrides are [`LOGIN_VIEW`] (public login actions) and [`APP_ACTION_VIEWS`]
//! / [`ApiClient::server_action_in_view`] (module actions with no owning screen).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{ACCEPT, CONTENT_TYPE, COOKIE, REFERER};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use url::Url;

use crate::auth::BiometricEnrolment;
pub use crate::auth::{
    DO_BIO_LOGIN, DO_LOGIN_MOBILE, DO_LOGOUT, DO_LOGOUT_MOBILE, GET_REQUEST_DOMAIN, GET_TOKEN,
    GET_UNIFIED_LOGIN_URL, LOGIN_SCREEN_DATA, REDIRECTION, TOGGLE_BIOMETRICS, UNIFIED_LOGIN_URL,
    UNIFIED_LOGOUT_URL,
};
use crate::catalogue::{self, ActionDef, ActionKind};
use crate::error::{Error, REQUEST_TIMEOUT, Result};
use crate::model::{
    AttendanceInfoOutput, BlockNotification, CardInfo, ClassDetails, ClassInfo, EnrolmentDocument,
    ExamImportantNote, ExamResultData, ExamResultItem, ExamResults, FinishDateTimeInfo,
    MobileLookup, ModuleAttendance, ModuleListEntry, Notification, NotificationDetails,
    NotificationListEntry, OtpDuration, OtpScreenControls, OtpSendResult, OtpValidateResult,
    OutstandingBalance, QuickPollQuestionList, QuickPollResponse, RoleInfo, StaffInfo,
    StudentNotificationReminder, StudentTests, TermPeriodInfo, UserInfo,
};
use crate::protocol::{
    CLIENT_ENV_BROWSER, CLIENT_ENV_HEADER, CLIENT_ENV_VALUE, CONTENT_TYPE as JSON_CONTENT_TYPE,
    CSRF_HEADER, ClientVariables, Envelope, LOCALE_HEADER, REQUEST_TOKEN_HEADER, RequestBody,
    SUSPENDED_POLL_INTERVAL_MS, SUSPENDED_POLL_MAX_ATTEMPTS, SuspendedRequest, SuspendedStatus,
    VersionInfo, csrf_from_cookie, is_json_content_type,
};

pub const PRODUCTION_BASE: &str = "https://osapps.np.edu.sg/NPGo/";

/// Typed results of the captured student Home refresh. The app currently uses
/// the reminder; the other two are kept so a future Home view can use the
/// server's refresh timestamp and student card without new protocol work.
#[derive(Debug, Clone)]
pub struct HomeRefresh {
    pub finish: FinishDateTimeInfo,
    pub card: CardInfo,
    pub reminder: StudentNotificationReminder,
    /// Live student class list from `ActionGetUserSchedule` (view
    /// `MainFlow.Home`), verified on a fresh authenticated session.
    pub schedule: Vec<ClassInfo>,
}

/// Public login view, verified live against `https://osapps.np.edu.sg/NPGo/`:
/// SSO and logout actions whose catalogue `viewName` is `*` must be called in
/// this view — the server rejects `"*"` with `No role validation found`. An
/// explicit caller argument, never a client/session default: protected screens
/// must not inherit the login view.
pub const LOGIN_VIEW: &str = "MainFlow.NPGoLogin";

pub const NOTIFICATION_LIST: &str =
    "screenservices/NPGo/PCM2/Notification/DataActionGetNotificationList";
pub const NOTIFICATION_DATA: &str =
    "screenservices/NPGo/PCM2/NotificationDetails/DataActionGetNotificationData";
pub const QUICK_POLL_DATA: &str =
    "screenservices/NPGo/PCM2/NotificationDetails/DataActionGetQuickPoll";
pub const SUBMIT_QUICK_POLL: &str =
    "screenservices/NPGo_WB/QuickPoll_Notification/QuickPoll/ActionSubmit_QuickPoll";
pub const ATTENDANCE_INFO: &str =
    "screenservices/NPGo/MainFlow/AttendanceTaken/DataActionGetAttendanceInfo";
pub const UPDATE_ATTENDANCE_REMARKS: &str =
    "screenservices/NPGo/MainFlow/AttendanceTaken/ActionUpdateAttendanceRemarks";
pub const UPDATE_ATTENDANCE_REMARKS_CLASS: &str =
    "screenservices/NPGo/ModuleAttendance/ClassDetails/ActionUpdateAttendanceRemarks";
pub const CLASS_DETAILS: &str =
    "screenservices/NPGo/ModuleAttendance/ClassDetails/DataActionGetClassDetails2";
pub const CLASS_STAFF: &str = "screenservices/NPGo_WB/Widgets/StaffDetail/DataActionGetClassStaffs";
pub const EXAM_RESULTS: &str = "screenservices/NPGo/PCM2/ExamResults/DataActionGetData_ExamResult";
pub const IMPORTANT_NOTES: &str =
    "screenservices/NPGo/PCM2/ExamResults/DataActionGetData_ImportantNotes";
pub const OUTSTANDING_BALANCE: &str =
    "screenservices/NPGo/PCM2/OutstandingBalance/DataActionGetData";
pub const MC_LIST_NPGO: &str = "screenservices/NPGo/PCM2/MCListPage/DataActionGetNPGo_MCList";
pub const MC_LIST_NPAL: &str = "screenservices/NPGo/PCM2/MCListPage/DataActionGetNPAL_MCList";
pub const USER_INFO: &str = "screenservices/NPGo/Common/UserInfo/DataActionGetUserNameFromServer";
pub const TERM_PERIOD: &str = "screenservices/NPGo/ActionGetCurrentTermPeriod_PL";
pub const MODULE_ATTENDANCE_LIST: &str =
    "screenservices/NPGo/ModuleAttendance/ModuleClassList/DataActionGetAttendanceList";

/// Marker returned by web-session adoption: the WebView cookie header is the
/// credential, and `GetUserNameFromServer` is a block aggregate that the live
/// server rejects with `No role validation found`, so it cannot confirm the
/// session. The name is deliberately not a plausible server value.
pub const WEB_SESSION_NAME_PLACEHOLDER: &str = "<web-session adopted; user name unknown>";

pub const BLOCKED_NOTIFICATION: &str =
    "screenservices/NPGo/PCM2/Notification/ActionCheck_StudentBlockNotification";
pub const LOGOUT: &str = "screenservices/NPGo/ActionDoLogout";
pub const LOGOUT_MOBILE: &str = "screenservices/NPGo/ActionDoLogoutMobile";
pub const FINISH_HOME: &str = "screenservices/NPGo/MainFlow/Home/ActionGetFinishDateTimeAndName";
pub const FINISH_MODULE_LIST: &str =
    "screenservices/NPGo/MainFlow/ModulesList/ActionGetFinishDateTimeAndName";
pub const ENROLMENT_LOOKUP: &str = "screenservices/NPGo/PCM2/E2_RetrieveLoginDetailsScreen/ActionEnrolment_GetStudentRegisteredMobileNumber";
pub const ENROLMENT_OTP_SEND: &str =
    "screenservices/NPGo/PCM2/E3_ConfirmMobileNumberScreen/ActionEnrolment_OTPSend";
pub const ENROLMENT_OTP_VALIDATE: &str =
    "screenservices/NPGo/PCM2/E4_EnterOTPScreen/ActionEnrolment_OTPValidate";
pub const ENROLMENT_OTP_CONTROLS: &str =
    "screenservices/NPGo/PCM2/E4_EnterOTPScreen/DataActionGetOTPScreenControls";
pub const ENROLMENT_OTP_DURATION: &str =
    "screenservices/NPGo_WB/PCM2/OTP_CountdownTimer/DataActionGetOTPDuration";
pub const ENROLMENT_WELCOME_LETTER: &str =
    "screenservices/NPGo/PCM2/E5_WelcomeLetter/ActionEnrolment_DownloadWelcomeLetter";
pub const ENROLMENT_ACCEPTANCE_LETTER: &str =
    "screenservices/NPGo/PCM2/E6_AcceptanceOfferLetter/ActionEnrolment_DownloadAcceptanceLetter";

pub const GET_USER_SCHEDULE: &str = "screenservices/NPGo/ActionGetUserSchedule";
pub const GET_IPL_CLASSES: &str = "screenservices/NPGo/ActionGetIPLClasses";
pub const GET_OAL_CLASSES: &str = "screenservices/NPGo/ActionGetOALClasses";
pub const SYNC_STUDENT_TESTS: &str = "screenservices/NPGo/ActionSyncStudentTests";
pub const SYNC_MODULE_LIST_PL: &str = "screenservices/NPGo/ActionSyncModuleList_PL";
pub const GET_CARD_INFO: &str = "screenservices/NPGo/ActionGetCardInfo";
pub const HOME_UNREAD_REMINDER: &str =
    "screenservices/NPGo/MainFlow/Home/DataActionGetUnreadNotificationForReminder";
pub const ACKNOWLEDGE_NOTIFICATION: &str =
    "screenservices/NPGo/PCM2/NotificationDetails/ActionAcknowledge_Notification";
// TOGGLE_BIOMETRICS is re-exported from `auth` above; it is the same catalogue path.

/// Stateless protocol client. It owns the HTTP cookie jar, but not UI state.
#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    jar: Arc<Jar>,
    base: Url,
    module_version: String,
    manual_cookie: Option<String>,
    manual_csrf: Option<String>,
    /// Cookie header captured from the in-app WebView at SSO callback time.
    /// It replaces the jar for the remainder of this SSO finish: the WebView
    /// and the XHR shared one jar in Cordova, so appending the old anonymous
    /// jar cookies would send duplicate `nr2Users`/session names.
    caller_cookie: Option<String>,
    /// Login-screen Referer set by the SSO begin flow and sent on the
    /// screen-service requests it makes. Per-client and opt-in: unrelated
    /// actions on a client that never began SSO send no Referer.
    screen_referer: Option<String>,
    locale: Option<String>,
    client_variables: Option<ClientVariables>,
    /// `OutSystems-client-env` value. `native` for the original mobile token
    /// flow, `browser` for an adopted WebView session: the shipped manifest
    /// loader sends `browser` for a plain top-level WebView, and `native` makes
    /// the server validate a mobile session (which has no web roles).
    client_env: &'static str,
    /// Wall-clock budget for one request. Enforced both by reqwest and by an
    /// outer `tokio::time::timeout` so a stalled call always yields a typed
    /// `Error::RequestTimeout` and can never pin the worker forever.
    request_timeout: Duration,
}

impl ApiClient {
    pub fn new(base: impl AsRef<str>) -> Result<Self> {
        Self::with_timeout(base, REQUEST_TIMEOUT)
    }

    /// Constructor with an explicit per-request budget. Production uses
    /// [`Self::new`] (30 s); tests use a short bound to exercise the timeout
    /// without waiting for the real deadline.
    pub fn with_timeout(base: impl AsRef<str>, request_timeout: Duration) -> Result<Self> {
        let base = Url::parse(base.as_ref())?;
        let jar = Arc::new(Jar::default());
        // reqwest 0.12's CookieService adds jar cookies only when the request
        // has no explicit COOKIE header. We build that header ourselves from
        // either the jar or the manual session, so there is no double send.
        let http = reqwest::Client::builder()
            .cookie_provider(jar.clone())
            .timeout(request_timeout)
            .connect_timeout(request_timeout.min(Duration::from_secs(10)))
            .build()?;
        Ok(Self {
            http,
            jar,
            base,
            module_version: catalogue::MODULE_VERSION_TOKEN.to_owned(),
            manual_cookie: None,
            manual_csrf: None,
            caller_cookie: None,
            screen_referer: None,
            locale: None,
            client_variables: None,
            client_env: CLIENT_ENV_VALUE,
            request_timeout,
        })
    }

    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    pub fn client_env(&self) -> &'static str {
        self.client_env
    }

    pub fn production() -> Result<Self> {
        Self::new(PRODUCTION_BASE)
    }

    /// Development-only session import. The mobile SSO flow populates the jar
    /// from `ActionDoLoginMobile`; this fallback bypasses browser interaction.
    pub fn with_session(
        base: impl AsRef<str>,
        cookie: impl Into<String>,
        csrf: Option<String>,
    ) -> Result<Self> {
        let mut client = Self::new(base)?;
        let cookie = cookie.into();
        client.manual_csrf = csrf.or_else(|| csrf_from_cookie(&cookie));
        client.manual_cookie = Some(cookie);
        Ok(client)
    }

    /// Drop an imported session after a real login so the jar takes over.
    pub fn clear_manual_session(&mut self) {
        self.manual_cookie = None;
        self.manual_csrf = None;
    }

    /// Apply a cookie header supplied by the caller (the in-app WebView's
    /// authenticated cookie jar). From here on this header is sent verbatim:
    /// no jar cookies are merged, because the WebView and the XHR shared a
    /// single cookie jar and duplicates of `nr2Users`/session names break the
    /// SSO exchange. The CSRF token is bound to `crf=` in that same header.
    pub fn set_cookie_header(&mut self, header: impl Into<String>) {
        let header = header.into();
        // The runtime URL-decodes the `nr2Users` value in `readCookie`, then
        // reads `crf=([^;]+)` and sends that decoded token in X-CSRFToken.
        // Bind it here so the WebView's own CSRF token reaches the server.
        if let Some(csrf) = csrf_from_cookie(&header) {
            self.manual_csrf = Some(csrf);
        }
        self.caller_cookie = Some(header);
    }

    /// True when a caller-supplied WebView cookie header is active. Used to
    /// allow an empty `ActionGetToken` response only on that authenticated leg.
    pub fn has_caller_cookie(&self) -> bool {
        self.caller_cookie
            .as_ref()
            .is_some_and(|header| !header.trim().is_empty())
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }

    pub fn module_version(&self) -> &str {
        &self.module_version
    }

    pub fn set_module_version(&mut self, value: impl Into<String>) {
        self.module_version = value.into();
    }

    pub fn set_locale(&mut self, value: Option<String>) {
        self.locale = value;
    }

    /// Resolve a screen-relative path against this client's base URL and record
    /// it as the Referer for screen-service requests. Surrounding slashes on
    /// `screen` are trimmed; empty input clears the Referer.
    pub fn set_screen_referer(&mut self, screen: impl AsRef<str>) {
        let screen = screen.as_ref().trim().trim_matches('/');
        self.screen_referer = if screen.is_empty() {
            None
        } else {
            self.base.join(screen).ok().map(|url| url.to_string())
        };
    }

    pub fn set_client_variables(&mut self, variables: Option<ClientVariables>) {
        self.client_variables = variables;
    }

    pub fn manual_cookie(&self) -> Option<&str> {
        self.manual_cookie.as_deref()
    }

    pub fn manual_csrf(&self) -> Option<&str> {
        self.manual_csrf.as_deref()
    }

    pub fn cookie_header_for(&self, url: &Url) -> Option<String> {
        if let Some(caller) = &self.caller_cookie {
            // Exact hand-off: the WebView header is authoritative; jar
            // cookies are never appended to it.
            return (!caller.trim().is_empty()).then(|| caller.clone());
        }
        if let Some(cookie) = &self.manual_cookie {
            return Some(cookie.clone());
        }
        let header = self.jar.cookies(url)?;
        let text = header.to_str().ok()?;
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub fn csrf_for(&self, url: &Url) -> String {
        if let Some(csrf) = &self.manual_csrf {
            return csrf.clone();
        }
        if let Some(cookie) = self.cookie_header_for(url) {
            if let Some(csrf) = csrf_from_cookie(&cookie) {
                return csrf;
            }
        }
        catalogue::ANONYMOUS_CSRF.to_owned()
    }

    pub fn is_logged_in(&self) -> bool {
        if self.manual_cookie.is_some() {
            return true;
        }
        self.cookie_header_for(&self.base)
            .is_some_and(|cookie| cookie.contains(catalogue::SESSION_COOKIE))
    }

    fn client_variables(&self) -> Option<Value> {
        let value = serde_json::to_value(self.client_variables.as_ref()?).ok()?;
        (!value.as_object().is_some_and(Map::is_empty)).then_some(value)
    }

    /// Build the exact request envelope with an explicit, concrete `viewName`.
    /// Exposed for offline contract tests; `call_in_view` is the only wire path.
    pub(crate) fn build_body<'a>(
        &'a self,
        action: &'a ActionDef,
        view: &'a str,
        input_parameters: Option<Value>,
        screen_variables: Map<String, Value>,
    ) -> RequestBody<'a> {
        let version_info = VersionInfo {
            module_version: &self.module_version,
            api_version: action.api_version,
        };
        match action.kind {
            ActionKind::ServerAction => RequestBody::server(
                version_info,
                view,
                input_parameters.unwrap_or_else(|| Value::Object(Map::new())),
                self.client_variables(),
            ),
            ActionKind::DataAction => RequestBody::data(
                version_info,
                view,
                screen_variables,
                self.client_variables(),
            ),
        }
    }

    pub async fn call(
        &self,
        action: &ActionDef,
        input_parameters: Value,
        screen_variables: Map<String, Value>,
    ) -> Result<Value> {
        self.call_in_view(
            action,
            action.view_name,
            Some(input_parameters),
            screen_variables,
        )
        .await
    }

    /// The only path that serialises an envelope for the wire. A catalogue
    /// entry with `view_name == "*"` is a wildcard, not a usable view: it is
    /// rejected here before a request is built, unless the caller supplied a
    /// concrete view through `server_action_in_view`.
    pub(crate) async fn call_in_view(
        &self,
        action: &ActionDef,
        view: &str,
        input_parameters: Option<Value>,
        screen_variables: Map<String, Value>,
    ) -> Result<Value> {
        let view = require_concrete_view(view, action)?;
        let url = self.base.join(action.path)?;
        let body = self.build_body(action, view, input_parameters, screen_variables);
        let diagnostic = action.path.ends_with("ActionSyncStudentTests");
        if diagnostic {
            let mut names = vec![
                "Accept",
                "Content-Type",
                "X-CSRFToken",
                "OutSystems-Request-Token",
            ];
            if self.cookie_header_for(&url).is_some() {
                names.push("Cookie");
            }
            if self.locale.is_some() {
                names.push("Locale");
            }
            if self.screen_referer.is_some() {
                names.push("Referer");
            }
            log::info!(
                "npgo: CT request url={url} headers={names:?} body={}",
                serde_json::to_string(&body).unwrap_or_default()
            );
        }
        // OutSystems.js allocates a token, sends it on the POST and uses it as
        // the poll key while a long action is pending. Generating it here keeps
        // the poll path available without inventing a token from the 503 body.
        let suspended = SuspendedRequest::new();
        let mut request = self
            .http
            .post(url.clone())
            .timeout(self.request_timeout)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
            .header(CSRF_HEADER, self.csrf_for(&url))
            .header(REQUEST_TOKEN_HEADER, &suspended.request_token)
            .json(&body);
        if let Some(cookie) = self.cookie_header_for(&url) {
            request = request.header(COOKIE, cookie);
        }
        if let Some(locale) = &self.locale {
            request = request.header(LOCALE_HEADER, locale);
        }
        // Set only by the SSO begin flow; other actions on a fresh client are
        // unaffected. `call_in_view` is the single wire path used by
        // `server_action_in_view`, so the login actions carry the Referer.
        if let Some(referer) = &self.screen_referer {
            request = request.header(REFERER, referer);
        }

        let result = self
            .bounded(action.path, async {
                let response = request.send().await?;
                let status = response.status().as_u16();
                let content_type = response
                    .headers()
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                let text = response.text().await?;
                if diagnostic {
                    let parsed = serde_json::from_str::<Value>(&text).ok();
                    let data = parsed.as_ref().and_then(|v| v.get("data"));
                    let keys: Vec<&str> = data
                        .and_then(Value::as_object)
                        .map(|map| map.keys().map(String::as_str).collect())
                        .unwrap_or_default();
                    let ct_len = data
                        .and_then(|d| d.get("CTList"))
                        .and_then(|v| {
                            v.as_array()
                                .map(Vec::len)
                                .or_else(|| v.get("List").and_then(Value::as_array).map(Vec::len))
                        });
                    log::info!(
                        "npgo: CT response status={status} type={content_type} bytes={} keys={keys:?} ct_released={:?} ct_len={ct_len:?}",
                        text.len(),
                        data.and_then(|d| d.get("IsCTReleased")).and_then(Value::as_bool)
                    );
                }
                self.parse_response(status, &content_type, text)
            })
            .await;
        if let Err(err) = &result {
            if is_role_required_error(err) {
                self.diagnose_roles().await;
            }
        }
        result
    }

    /// Response handling is pure so it can be tested without a server.
    pub(crate) fn parse_response(
        &self,
        status: u16,
        content_type: &str,
        text: String,
    ) -> Result<Value> {
        let is_json = is_json_content_type(content_type);
        if status == 404 {
            let flags = serde_json::from_str::<Envelope>(&text)
                .ok()
                .and_then(|e| e.version_changed());
            return Err(Error::ViewChanged {
                module_changed: flags.is_some_and(|(m, _)| m),
                api_changed: flags.is_some_and(|(_, a)| a),
            });
        }
        if !(200..300).contains(&status) && !(status == 503 && is_json) {
            return Err(Error::HttpStatus(status, text));
        }
        if !is_json && crate::error::is_web_page(content_type, &text) {
            return Err(Error::Other(format!(
                "{} ({status})",
                crate::error::WEB_PAGE_RESPONSE
            )));
        }
        let envelope: Envelope = serde_json::from_str(&text).map_err(|e| {
            Error::Other(format!("invalid server response ({status}): {e}: {text}"))
        })?;
        if status == 503 {
            // OutSystems.js parses a JSON 503 exactly like a normal envelope,
            // only skipping the version checks. The suspension key arrived in
            // the OutSystems-Request-Token header, not in this body; do not
            // reinterpret a legitimate `data` payload as a request token.
            if let Some(exception) = envelope.exception.filter(|v| !v.is_null()) {
                return Err(Error::from_outystems_exception(exception));
            }
            return Ok(envelope.data.unwrap_or(Value::Null));
        }
        envelope.into_data()
    }

    /// Bind every wire call to a wall-clock budget. reqwest already has a
    /// client-level timeout, but the outer bound guarantees a typed error even
    /// if a lower layer (DNS, connection pool, body read) stalls past it.
    async fn bounded<T>(&self, action: &str, future: impl Future<Output = Result<T>>) -> Result<T> {
        let budget = self.request_timeout;
        let timed_out = || Error::RequestTimeout {
            action: action.to_owned(),
            millis: budget.as_millis().min(u64::MAX as u128) as u64,
        };
        match tokio::time::timeout(budget, future).await {
            Ok(Err(Error::Http(error))) if error.is_timeout() => Err(timed_out()),
            Ok(result) => result,
            Err(_) => Err(timed_out()),
        }
    }

    /// Call a server action with its caller-screen `viewName`.
    ///
    /// Screen-scoped actions use their catalogue view. Actions whose catalogue
    /// entry declares `"*"` are module actions with no owning screen: the app
    /// must supply the screen it is calling from via [`APP_ACTION_VIEWS`], or
    /// the call fails closed. Use [`ApiClient::server_action_in_view`] when the
    /// same action is invoked from more than one screen.
    pub async fn server_action(&self, name: &str, inputs: Value) -> Result<Value> {
        let action = self.find(name)?;
        let view = if action.view_name == "*" {
            app_view_for(action).ok_or_else(|| {
                Error::Unverified(format!(
                    "action {} has no app caller view; '*' is rejected by the server (use server_action_in_view with the calling screen)",
                    action.path
                ))
            })?
        } else {
            action.view_name
        };
        self.call_in_view(action, view, Some(inputs), Map::new())
            .await
    }

    /// Call a server action in an explicitly supplied view.
    ///
    /// Required for SSO login actions and for module actions invoked from a
    /// screen other than their mapped default. The view is a per-call argument
    /// only: no client-wide default is stored, so a protected screen cannot
    /// silently inherit the public login view. `"*"` and empty views are
    /// always rejected here.
    pub async fn server_action_in_view(
        &self,
        view: &str,
        name: &str,
        inputs: Value,
    ) -> Result<Value> {
        let action = self.find(name)?;
        if action.kind != ActionKind::ServerAction {
            return Err(Error::Other(format!("{name} is not a server action")));
        }
        require_concrete_view(view, action)?;
        self.call_in_view(action, view, Some(inputs), Map::new())
            .await
    }

    pub async fn data_action(
        &self,
        name: &str,
        screen_variables: Map<String, Value>,
    ) -> Result<Value> {
        let action = self.find(name)?;
        if action.kind != ActionKind::DataAction {
            return Err(Error::Other(format!("{name} is not a data action")));
        }
        validate_variables(action, &screen_variables)?;
        self.call(action, Value::Null, screen_variables).await
    }

    pub fn find(&self, name: &str) -> Result<&'static ActionDef> {
        catalogue::find(name)
            .or_else(|| catalogue::find_by_suffix(name))
            .ok_or_else(|| Error::UnknownAction(name.to_owned()))
    }

    /// Fetch the cached application manifest. `manifest.versionToken` replaces
    /// `moduleVersion` for subsequent calls after an upgrade.
    pub async fn fetch_manifest(&self) -> Result<Value> {
        self.get_json_with_env(self.base.join("moduleservices/moduleinfo?cached")?, true)
            .await
    }

    pub async fn fetch_latest_version(&self) -> Result<Value> {
        self.get_json_with_env(
            self.base
                .join(&format!("moduleservices/moduleversioninfo?{}", now_ms()))?,
            true,
        )
        .await
    }

    pub async fn fetch_roles(&self) -> Result<Value> {
        self.get_json(self.base.join("moduleservices/roles")?).await
    }

    /// Extract the deployment token from either manifest endpoint response.
    pub fn module_version_from_manifest(value: &Value) -> Option<String> {
        value
            .get("manifest")
            .and_then(|m| m.get("versionToken"))
            .or_else(|| value.get("versionToken"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    }

    async fn get_json(&self, url: Url) -> Result<Value> {
        self.get_json_with_env(url, false).await
    }

    /// Only the manifest loader (`moduleinfo` / `moduleversioninfo`) sends
    /// `OutSystems-client-env`. Screen services, roles and suspended polling
    /// never do — confirmed by the 2026-11-25 authenticated web capture.
    async fn get_json_with_env(&self, url: Url, include_client_env: bool) -> Result<Value> {
        let mut request = self
            .http
            .get(url.clone())
            .header(ACCEPT, "application/json")
            .header(CSRF_HEADER, self.csrf_for(&url));
        if include_client_env {
            request = request.header(CLIENT_ENV_HEADER, self.client_env);
        }
        if let Some(cookie) = self.cookie_header_for(&url) {
            request = request.header(COOKIE, cookie);
        }
        let label = format!("GET {}", url.path());
        self.bounded(&label, async {
            let response = request.send().await?;
            let status = response.status();
            let content_type = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            let text = response.text().await?;
            if !status.is_success() {
                return Err(Error::HttpStatus(status.as_u16(), text));
            }
            if !is_json_content_type(&content_type)
                && crate::error::is_web_page(&content_type, &text)
            {
                return Err(Error::Other(format!(
                    "{} ({})",
                    crate::error::WEB_PAGE_RESPONSE,
                    status.as_u16()
                )));
            }
            Ok(serde_json::from_str(&text)?)
        })
        .await
    }

    /// Build the suspended-request poll GET. The shipped runtime's GET helper
    /// sets locale/CSRF/Content-Type/Accept for every GET, and reqwest sends the
    /// session cookie when one is present. Kept separate from `call_in_view` so
    /// tests can inspect the exact request without a network.
    fn build_suspended_poll_request(&self, request: &SuspendedRequest) -> Result<reqwest::Request> {
        let url = self.base.join(&request.poll_path())?;
        let mut builder = self
            .http
            .get(url.clone())
            .timeout(Duration::from_millis(
                crate::protocol::SUSPENDED_POLL_TIMEOUT_MS,
            ))
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
            .header(CSRF_HEADER, self.csrf_for(&url));
        if let Some(cookie) = self.cookie_header_for(&url) {
            builder = builder.header(COOKIE, cookie);
        }
        if let Some(locale) = &self.locale {
            builder = builder.header(LOCALE_HEADER, locale);
        }
        Ok(builder.build()?)
    }

    async fn poll_suspended_once(&self, request: &SuspendedRequest) -> Result<SuspendedStatus> {
        let built = self.build_suspended_poll_request(request)?;
        let budget = Duration::from_millis(crate::protocol::SUSPENDED_POLL_TIMEOUT_MS);
        let timed_out = || Error::RequestTimeout {
            action: "checkrequestsuspended".to_owned(),
            millis: budget.as_millis() as u64,
        };
        let outcome = tokio::time::timeout(budget, async {
            let response = self.http.execute(built).await?;
            let status = response.status();
            let text = response.text().await?;
            if !status.is_success() {
                return Err(Error::HttpStatus(status.as_u16(), text));
            }
            SuspendedStatus::from_value(serde_json::from_str(&text)?)
        })
        .await;
        match outcome {
            Ok(Err(Error::Http(error))) if error.is_timeout() => Err(timed_out()),
            Ok(result) => result,
            Err(_) => Err(timed_out()),
        }
    }

    /// Poll a suspended request with a bounded attempt count. The response
    /// shape is not in the shipped bundle, so an unknown body fails closed with
    /// `Error::Unverified`; a token that stays pending fails with a precise
    /// `Error::SuspendedPollExhausted` instead of hanging the worker.
    pub async fn poll_suspended(&self, request: &SuspendedRequest) -> Result<SuspendedStatus> {
        self.poll_suspended_bounded(
            request,
            SUSPENDED_POLL_MAX_ATTEMPTS,
            Duration::from_millis(SUSPENDED_POLL_INTERVAL_MS),
        )
        .await
    }

    pub async fn poll_suspended_bounded(
        &self,
        request: &SuspendedRequest,
        max_attempts: u32,
        interval: Duration,
    ) -> Result<SuspendedStatus> {
        let attempts = max_attempts.max(1);
        for attempt in 1..=attempts {
            match self.poll_suspended_once(request).await? {
                completed @ SuspendedStatus::Completed(_) => return Ok(completed),
                SuspendedStatus::Pending(_) if attempt == attempts => {
                    return Err(Error::SuspendedPollExhausted {
                        token: request.request_token.clone(),
                        attempts,
                    });
                }
                SuspendedStatus::Pending(_) => tokio::time::sleep(interval).await,
            }
        }
        Err(Error::SuspendedPollExhausted {
            token: request.request_token.clone(),
            attempts,
        })
    }

    // -----------------------------------------------------------------------
    // App-facing convenience methods
    // -----------------------------------------------------------------------

    /// `DataActionGetNotificationList` → `Notification: { List: [row] }`.
    /// Each captured row nests `NotificationStudent` and `Notification`; keep
    /// the read/acknowledge state instead of flattening it away.
    pub async fn notifications(&self, max_records: i64) -> Result<Vec<NotificationListEntry>> {
        let data = self
            .data_action(NOTIFICATION_LIST, vars([("MaxRecords", json(max_records))]))
            .await?;
        extract_list(&data, "Notification", "notification_list")
    }

    pub async fn notification_details(&self, notification_id: i64) -> Result<NotificationDetails> {
        let id = vars([("NotificationId", json(notification_id))]);
        let data = self.data_action(NOTIFICATION_DATA, id.clone()).await?;
        let notification = parse_listish::<Notification>(field(data, "Notifications")?)?
            .into_iter()
            .next();
        let data = self.data_action(QUICK_POLL_DATA, id).await?;
        let quick_poll =
            parse_listish::<QuickPollQuestionList>(field(data, "QuickPollQuestions")?)?;
        Ok(NotificationDetails {
            notification,
            quick_poll,
        })
    }

    pub async fn submit_quick_poll(
        &self,
        notification_id: i64,
        responses: Vec<QuickPollResponse>,
    ) -> Result<()> {
        self.server_action(
            SUBMIT_QUICK_POLL,
            json!({"NotificationId": notification_id, "QuickPollResponse": responses}),
        )
        .await?;
        Ok(())
    }

    pub async fn attendance_info(
        &self,
        token: &str,
        redirect: i64,
    ) -> Result<AttendanceInfoOutput> {
        // The shipped AttendanceTaken screen sends both `Token` (the route
        // input) and `TrimmedToken` (its `DropFromStart` derivative) in
        // `screenData.variables`; the data action reads the trimmed value. A
        // request with only `Token` is answered with "token is not valid" even
        // for a freshly scanned code.
        let data = self
            .data_action(ATTENDANCE_INFO, attendance_info_vars(token, redirect))
            .await?;
        parse_struct(data)
    }

    /// `ModuleAttendance/ClassDetails/DataActionGetClassDetails2`.
    /// The captured screen sends the route input and its current remark draft
    /// as screen variables; a fresh detail read sends an empty remark.
    pub async fn class_details(&self, class_key: &str) -> Result<ClassDetails> {
        let data = self
            .data_action(
                CLASS_DETAILS,
                vars([
                    ("ModuleClassPrimaryKey", json(class_key)),
                    ("StudentRemark", json!("")),
                ]),
            )
            .await?;
        let details = unverified_field(&data, "ClassDetails", "class_details")?;
        parse_unverified(details, "class_details.ClassDetails")
    }

    /// `NPGo_WB/Widgets/StaffDetail/DataActionGetClassStaffs`.
    /// `ClassDetails2` declares `StaffInfo` but the live response omits it; the
    /// shipped StaffDetail widget calls this action with the class and module.
    pub async fn class_staff(&self, class_key: &str, module_id: &str) -> Result<Vec<StaffInfo>> {
        let action = self.find(CLASS_STAFF)?;
        let variables = vars([
            ("ModuleClassId", json(class_key)),
            ("ModuleId", json(module_id)),
        ]);
        validate_variables(action, &variables)?;
        // The StaffDetail block is embedded in ClassDetails; the block's own
        // view has no role-validation entry, so call it under the owning screen.
        let data = self
            .call_in_view(action, "ModuleAttendance.ClassDetails", None, variables)
            .await?;
        extract_list(&data, "StaffInfoList", "class_staff")
    }

    pub async fn update_attendance_remarks(
        &self,
        student_attendance_id: &str,
        remarks: &str,
    ) -> Result<()> {
        self.update_remarks_at(UPDATE_ATTENDANCE_REMARKS, student_attendance_id, remarks)
            .await
    }

    pub async fn update_attendance_remarks_class(
        &self,
        student_attendance_id: &str,
        remarks: &str,
    ) -> Result<()> {
        self.update_remarks_at(
            UPDATE_ATTENDANCE_REMARKS_CLASS,
            student_attendance_id,
            remarks,
        )
        .await
    }

    async fn update_remarks_at(&self, path: &str, id: &str, remarks: &str) -> Result<()> {
        self.server_action(path, json!({"StudentAttendanceId": id, "Remarks": remarks}))
            .await?;
        Ok(())
    }

    pub async fn exam_results(&self, career: &str) -> Result<ExamResults> {
        let data = self
            .data_action(EXAM_RESULTS, vars([("SelectedCareer", json(career))]))
            .await?;
        let exam_result_data =
            parse_exam_result_data(exam_field(&data, "ExamResult_Data", "exam_results")?.clone())?;
        let error_msg = optional_string(&data, "ErrorMsg");
        let data = self
            .data_action(IMPORTANT_NOTES, vars([("SelectedCareer", json(career))]))
            .await?;
        let important_notes = parse_important_notes(&data)?;
        Ok(ExamResults {
            exam_result_data,
            error_msg,
            important_notes,
        })
    }

    pub async fn outstanding_balance(&self) -> Result<OutstandingBalance> {
        let data = self.data_action(OUTSTANDING_BALANCE, Map::new()).await?;
        Ok(OutstandingBalance {
            make_payment_url: optional_string(&data, "MakePaymentURL"),
            outstanding_fee: parse_field(data, "OutstandingFee")?,
        })
    }

    pub(crate) fn with_request_budget(&self, request_timeout: Duration) -> Self {
        let mut client = self.clone();
        client.request_timeout = request_timeout;
        client
    }

    /// Revoke the server session. Both catalogue entries declare `"*"`, so the
    /// live-verified login view is supplied explicitly for each action.
    pub async fn logout(&self) -> Result<()> {
        self.server_action_in_view(LOGIN_VIEW, LOGOUT, json!({}))
            .await?;
        self.server_action_in_view(LOGIN_VIEW, LOGOUT_MOBILE, json!({}))
            .await?;
        Ok(())
    }

    /// Block aggregate in `Common.UserInfo`. Not usable as an adoption check:
    /// the live server rejects every candidate view with
    /// `No role validation found`. Kept for diagnostics only.
    pub async fn user_info(&self) -> Result<UserInfo> {
        parse_struct(self.data_action(USER_INFO, Map::new()).await?)
    }

    /// Adopt an already-authenticated NPGo web session owned by the in-app
    /// WebView. After "Login with email" the site returns to `/NPGo/` with an
    /// `nr2Users` session cookie; that cookie header is authoritative and is
    /// sent verbatim, while `X-CSRFToken` is the URL-decoded `crf=` token
    /// bound by `set_cookie_header`.
    ///
    /// No token exchange is involved: unlike the mobile callback path, this
    /// leg sends neither `ActionGetToken` nor `ActionDoLoginMobile` — the site
    /// already established the server session. The exact cookie header *is* the
    /// credential; no server round trip is needed to adopt it.
    ///
    /// `DataActionGetUserNameFromServer` is a block aggregate and the live
    /// server rejects every candidate view with `No role validation found`, so
    /// it is not used as a confirmation. The returned `UserInfo` carries a
    /// clearly marked placeholder name; real data comes from the authenticated
    /// Home/server actions the app calls next. Callers that already know the
    /// user's name can supply it via [`Self::adopt_web_session_with_name`].
    pub async fn adopt_web_session(&mut self, cookie_header: &str) -> Result<UserInfo> {
        self.adopt_web_session_with_name(cookie_header, WEB_SESSION_NAME_PLACEHOLDER)
            .await
    }

    /// Same adoption as [`Self::adopt_web_session`], with a caller-supplied
    /// display name. The name is only metadata; it is never sent to the server
    /// and never treated as proof of authentication.
    pub async fn adopt_web_session_with_name(
        &mut self,
        cookie_header: &str,
        user_name: &str,
    ) -> Result<UserInfo> {
        let header = cookie_header.trim();
        if header.is_empty() {
            return Err(Error::Unverified(
                "adopt_web_session requires the WebView cookie header".into(),
            ));
        }
        if !header.contains(catalogue::SESSION_COOKIE) {
            return Err(Error::Unverified(
                "adopt_web_session: cookie header has no nr2Users session cookie".into(),
            ));
        }
        self.set_cookie_header(header.to_owned());
        // The WebView is a plain top-level browser context, not the OutSystems
        // native shell. Keep the client env consistent with the session we just
        // adopted so the server uses web-session role validation.
        self.client_env = CLIENT_ENV_BROWSER;
        Ok(UserInfo {
            user_name: user_name.to_owned(),
            is_saml_auth_configured: false,
        })
    }

    pub async fn is_student_blocked(&self) -> Result<bool> {
        let data = self.server_action(BLOCKED_NOTIFICATION, json!({})).await?;
        Ok(parse_struct::<BlockNotification>(data)?.has_block_notification)
    }

    // App-requested typed sync-unit reads -------------------------------------
    // These extract the catalogue's declared output field and fail closed with
    // Error::Unverified when the wrapper is absent or of an unobserved shape.

    /// `ActionGetUserSchedule` → `List: ClassInfoList`.
    pub async fn user_schedule(&self) -> Result<Vec<ClassInfo>> {
        let data = self.server_action(GET_USER_SCHEDULE, json!({})).await?;
        extract_list(&data, "List", "user_schedule")
    }

    /// `ActionGetOALClasses` → `List: ClassInfoList`. OAL classes are the
    /// non-timetable "other" classes shown beside CT and exam schedules.
    pub async fn oal_classes(&self) -> Result<Vec<ClassInfo>> {
        let data = self.server_action(GET_OAL_CLASSES, json!({})).await?;
        extract_list(&data, "List", "oal_classes")
    }

    /// The action's role validation is armed by rendering the caller screen.
    /// The website and the shipped mobile app both open Timetable first; this
    /// native client calls the action directly, so prime the screen here.
    pub async fn prime_timetable_screen(&self) -> Result<()> {
        let url = self.base.join("Timetable")?;
        let mut request = self
            .http
            .get(url.clone())
            .timeout(self.request_timeout)
            .header(
                ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            );
        if let Some(cookie) = self.cookie_header_for(&url) {
            request = request.header(COOKIE, cookie);
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        if !(200..300).contains(&status) {
            log::info!("npgo: timetable prime status={status} type={content_type}");
            return Err(Error::HttpStatus(status, String::new()));
        }
        let body = response.text().await?;
        log::info!(
            "npgo: timetable prime status={status} type={content_type} bytes={}",
            body.len()
        );
        Ok(())
    }

    /// `ActionSyncStudentTests` → release flags plus the CT and exam lists.
    /// The screen that calls this action is `MainFlow.Timetable`.
    pub async fn student_tests(&self) -> Result<StudentTests> {
        if let Err(error) = self.prime_timetable_screen().await {
            log::info!("npgo: timetable screen prime failed: {error}");
        }
        let data = self.server_action(SYNC_STUDENT_TESTS, json!({})).await?;
        parse_unverified(data, "student_tests")
    }

    /// `ActionSyncModuleList_PL` → `Modules: ModuleList2List`.
    pub async fn module_list(&self) -> Result<Vec<ModuleListEntry>> {
        let data = self.server_action(SYNC_MODULE_LIST_PL, json!({})).await?;
        extract_list(&data, "Modules", "module_list")
    }

    /// `ActionGetCurrentTermPeriod_PL` → four date fields, captured with the
    /// `MainFlow.ModulesList` caller view.
    pub async fn term_period(&self) -> Result<TermPeriodInfo> {
        let data = self.server_action(TERM_PERIOD, json!({})).await?;
        let info: TermPeriodInfo = parse_unverified(data, "term_period")?;
        if info.term_begin_date.is_empty() || info.term_end_date.is_empty() {
            return Err(Error::Unverified(
                "term_period: server returned no term begin/end dates".into(),
            ));
        }
        Ok(info)
    }

    /// `ModuleAttendance/ModuleClassList/DataActionGetAttendanceList`.
    /// The captured screen sends `ModuleId`, `PercentValue`,
    /// `PeriodRefreshIndex` and `_moduleIdInDataFetchStatus` as screen
    /// variables, in the owning view `ModuleAttendance.ModuleClassList`.
    pub async fn module_attendance(
        &self,
        module_id: &str,
        percent_value: i64,
    ) -> Result<ModuleAttendance> {
        let variables = vars([
            ("ModuleId", json!(module_id)),
            ("PercentValue", json!(percent_value)),
            ("PeriodRefreshIndex", json!(0)),
            ("_moduleIdInDataFetchStatus", json!(1)),
        ]);
        let data = self.data_action(MODULE_ATTENDANCE_LIST, variables).await?;
        unverified_field(&data, "List", "module_attendance")?;
        unverified_field(&data, "Percentage", "module_attendance")?;
        let attendance: ModuleAttendance = parse_unverified(data, "module_attendance")?;
        Ok(attendance)
    }

    /// `ActionGetCardInfo` → `StudentInfo` + `CurrentDateTime`.
    pub async fn card_info(&self) -> Result<CardInfo> {
        let data = self.server_action(GET_CARD_INFO, json!({})).await?;
        extract_card(&data)
    }

    /// `DataActionGetUnreadNotificationForReminder` → `NotificationRecord`.
    /// Fields are exactly those of `NPGo_BL.model$StudentNotificationReminderRec`.
    /// Home reminder data action with the exact `screenData.variables` sent by
    /// the captured authenticated browser: today's date, an empty
    /// `ClassInfoList` (the browser's fresh profile had no synced classes) and
    /// a closed popup. No local class data is fabricated here.
    pub async fn home_unread_reminder(&self) -> Result<StudentNotificationReminder> {
        let variables = vars([
            (
                "SelectedDate",
                json(chrono::Local::now().format("%Y-%m-%d").to_string()),
            ),
            (
                "FilteredList",
                json!({
                    "List": [],
                    "EmptyListItem": {
                        "PrimaryKey": "",
                        "Subject": "",
                        "Location": "",
                        "StartTime": "1900-01-01T00:00:00",
                        "EndTime": "1900-01-01T00:00:00",
                        "ClassTypeId": 0,
                        "ClassTypeLabel": "",
                        "SeatNo": "",
                    }
                }),
            ),
            ("ShowReminderPopup", json(false)),
        ]);
        let data = self.data_action(HOME_UNREAD_REMINDER, variables).await?;
        extract_reminder(&data)
    }

    /// Authenticated student Home refresh: finish-date rule, card info,
    /// reminder, then the live class list. `ActionGetUserSchedule` is the
    /// student Home schedule on a fresh session (verified HTTP 200 with the
    /// catalogue apiVersion); an earlier `Support_AppSubmission role required`
    /// was a stale-session artifact, not a wrong-action signal.
    pub async fn home_refresh(&self) -> Result<HomeRefresh> {
        let finish = self.finish_date_time(FINISH_HOME, false).await?;
        let card = self.card_info().await?;
        let reminder = self.home_unread_reminder().await?;
        let schedule = self.user_schedule().await?;
        Ok(HomeRefresh {
            finish,
            card,
            reminder,
            schedule,
        })
    }

    /// `ActionAcknowledge_Notification(NotificationId)`; no declared outputs.
    pub async fn acknowledge_notification(&self, notification_id: i64) -> Result<()> {
        self.server_action(
            ACKNOWLEDGE_NOTIFICATION,
            acknowledge_inputs(notification_id),
        )
        .await?;
        Ok(())
    }

    pub async fn toggle_biometrics(
        &self,
        device_id: &str,
        enable: bool,
    ) -> Result<BiometricEnrolment> {
        crate::auth::toggle_biometrics(self, device_id, enable).await
    }

    /// `ActionGetFinishDateTimeAndName(IsFetchName)` for the sync refresh rule.
    pub async fn finish_date_time(
        &self,
        path: &str,
        fetch_name: bool,
    ) -> Result<FinishDateTimeInfo> {
        let data = self
            .server_action(path, json!({"isFetchName": fetch_name}))
            .await?;
        parse_struct(data)
    }

    pub async fn roles(&self) -> Result<Vec<RoleInfo>> {
        parse_listish(self.fetch_roles().await?)
    }

    // E2–E7 freshman enrolment ------------------------------------------------

    pub async fn enrolment_lookup_mobile(
        &self,
        id_type: &str,
        nric: &str,
        dob: &str,
        email: &str,
    ) -> Result<MobileLookup> {
        parse_struct(
            self.server_action(
                ENROLMENT_LOOKUP,
                json!({"IDType": id_type, "NRIC": nric, "DOB": dob, "Email": email}),
            )
            .await?,
        )
    }

    pub async fn enrolment_otp_send(&self) -> Result<OtpSendResult> {
        parse_struct(self.server_action(ENROLMENT_OTP_SEND, json!({})).await?)
    }

    pub async fn enrolment_otp_validate(&self, otp: &str) -> Result<OtpValidateResult> {
        parse_struct(
            self.server_action(ENROLMENT_OTP_VALIDATE, json!({"OTPValue": otp}))
                .await?,
        )
    }

    pub async fn enrolment_otp_controls(&self) -> Result<OtpScreenControls> {
        let data = self.data_action(ENROLMENT_OTP_CONTROLS, Map::new()).await?;
        parse_listish(field(data, "Values")?)?
            .into_iter()
            .next()
            .ok_or_else(|| Error::Unverified("GetOTPScreenControls.Values was empty".into()))
    }

    pub async fn enrolment_otp_duration(&self, is_otp_empty: bool) -> Result<i64> {
        let data = self
            .data_action(
                ENROLMENT_OTP_DURATION,
                vars([("IsOTPEmpty", json(is_otp_empty))]),
            )
            .await?;
        Ok(parse_struct::<OtpDuration>(data)?.value)
    }

    pub async fn enrolment_welcome_letter(&self) -> Result<EnrolmentDocument> {
        parse_struct(
            self.server_action(ENROLMENT_WELCOME_LETTER, json!({}))
                .await?,
        )
    }

    pub async fn enrolment_acceptance_letter(&self) -> Result<EnrolmentDocument> {
        parse_struct(
            self.server_action(ENROLMENT_ACCEPTANCE_LETTER, json!({}))
                .await?,
        )
    }
}

impl std::fmt::Debug for ApiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiClient")
            .field("base", &self.base.as_str())
            .field("module_version", &self.module_version)
            .field("manual_session", &self.manual_cookie.is_some())
            .field("locale", &self.locale)
            .finish_non_exhaustive()
    }
}

/// Development session-import validation. `Common.UserInfo`'s
/// `DataActionGetUserNameFromServer` is a block aggregate the live server
/// rejects with `No role validation found`, so it is NOT a usable gate here.
/// Validate instead with the two calls that succeed for a student session:
/// `moduleservices/roles` and the roleful Home schedule action
/// (`ActionGetUserSchedule`, view `MainFlow.Home`). The returned `UserInfo` is
/// a typed success marker with a clearly marked placeholder name; the caller
/// enters live and uses the real Home refresh for display data.
pub async fn session_probe(base: &str, cookie: &str, csrf: Option<&str>) -> Result<UserInfo> {
    if cookie.trim().is_empty() {
        return Err(Error::Unverified(
            "session_probe requires a non-empty imported nr2Users cookie".into(),
        ));
    }
    let client = ApiClient::with_session(base, cookie, csrf.map(ToOwned::to_owned))?;
    client.fetch_roles().await?;
    let classes = client.user_schedule().await?;
    Ok(UserInfo {
        user_name: format!(
            "{} ({} class(es) loaded)",
            WEB_SESSION_NAME_PLACEHOLDER,
            classes.len()
        ),
        is_saml_auth_configured: false,
    })
}

/// Alias for [`session_probe`], named for the app's validation call site.
pub async fn validate_session(base: &str, cookie: &str, csrf: Option<&str>) -> Result<UserInfo> {
    session_probe(base, cookie, csrf).await
}

/// Screen views used by app-originated calls. The catalogue marks module
/// server actions with `"*"` because they have no owning screen, but the live
/// server validates roles from the **caller screen** and rejects `"*"` with
/// `No role validation found` (verified on `ActionGetUserSchedule`). These are
/// explicit caller-screen choices, keyed by exact catalogue path; actions not
/// listed here must be called with [`ApiClient::server_action_in_view`].
///
/// SSO login/logout actions are intentionally absent: they always pass
/// [`LOGIN_VIEW`] through `server_action_in_view`.
pub const APP_ACTION_VIEWS: &[(&str, &str)] = &[
    // Home
    ("screenservices/NPGo/ActionGetUserSchedule", "MainFlow.Home"),
    (
        "screenservices/NPGo_Notification/ActionRegisterUserToken",
        "MainFlow.Home",
    ),
    // Modules list
    (
        "screenservices/NPGo/ActionSyncModuleList_PL",
        "MainFlow.ModulesList",
    ),
    (
        "screenservices/NPGo/ActionGetCurrentTermPeriod_PL",
        "MainFlow.ModulesList",
    ),
    // Card info is called from Home as well as eCard; the captured student
    // session sends viewName `MainFlow.Home` for the Home call.
    ("screenservices/NPGo/ActionGetCardInfo", "MainFlow.Home"),
    // Timetable
    (
        "screenservices/NPGo/ActionGetIPLClasses",
        "MainFlow.Timetable",
    ),
    (
        "screenservices/NPGo/ActionGetOALClasses",
        "MainFlow.Timetable",
    ),
    (
        "screenservices/NPGo/ActionSyncStudentTests",
        "MainFlow.Timetable",
    ),
    // Other app screens
    (
        "screenservices/NPGo/ActionToggleBiometrics",
        "PCM2.MorePage",
    ),
    (
        "screenservices/NPGo/ActionValidateMCPartial",
        "PCM2.MCEditPage",
    ),
    (
        "screenservices/NPGo/ActionFT_NewUpdateAvailablePopup",
        LOGIN_VIEW,
    ),
    ("screenservices/NPGo/ActionGet_NPGo_MinVersion", LOGIN_VIEW),
    ("screenservices/NPGo/ActionUser_IsExternalUser", LOGIN_VIEW),
];

fn app_view_for(action: &ActionDef) -> Option<&'static str> {
    APP_ACTION_VIEWS
        .iter()
        .find(|(path, _)| *path == action.path)
        .map(|(_, view)| *view)
}

/// Validate `viewName` at the owning boundary. The shipped runtime always
/// sends a caller screen; `"*"` is a catalogue placeholder, not a usable value
/// on the wire, and the live server rejects it with `No role validation found`.
fn require_concrete_view<'a>(view: &'a str, action: &ActionDef) -> Result<&'a str> {
    if view == "*" || view.trim().is_empty() {
        return Err(Error::Unverified(format!(
            "action {} has no concrete viewName ('*' or empty); use server_action_in_view with the calling screen",
            action.path
        )));
    }
    Ok(view)
}

/// Role keys are published by the shipped `NPGo.controller.js` `roles` table.
/// Only the human-readable names are ever logged.
const ROLE_KEY_NAMES: &[(&str, &str)] = &[
    ("ngdwzYYlI0mK4pwlCn1xcQ*VMkVWbKqyEi16_HxSpdRQA", "Students"),
    (
        "ngdwzYYlI0mK4pwlCn1xcQ*EF0tmdVQyk2VMO06L5G2lw",
        "Support_AppSubmission",
    ),
    (
        "ngdwzYYlI0mK4pwlCn1xcQ*SMPyxozwB0e8Ttdug2QbDA",
        "Support_DataAdmin",
    ),
    ("ngdwzYYlI0mK4pwlCn1xcQ*W6VgRwe_5kO+0vJtTnayXg", "Freshmen"),
];

fn is_role_required_error(err: &Error) -> bool {
    match err {
        Error::Server { message, .. } => message.contains("role required"),
        Error::HttpStatus(_, body) => body.contains("role required"),
        _ => false,
    }
}

impl ApiClient {
    /// Failure-path diagnostic: fetch `moduleservices/roles` with the adopted
    /// session and log which known role names are present. Never logs keys or
    /// cookie values, and never changes the error returned to the caller.
    async fn diagnose_roles(&self) {
        match self.fetch_roles().await {
            Ok(value) => {
                let info = value
                    .get("rolesInfo")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let names: Vec<&str> = ROLE_KEY_NAMES
                    .iter()
                    .filter(|(key, _)| info.contains(*key))
                    .map(|(_, name)| *name)
                    .collect();
                log::info!(
                    "npgo: session roles after role error: {}",
                    if names.is_empty() {
                        "none-of-known-roles".to_owned()
                    } else {
                        names.join(",")
                    }
                );
            }
            Err(_) => log::info!("npgo: roles diagnostic unavailable after role error"),
        }
    }
}

fn vars<const N: usize>(pairs: [(&str, Value); N]) -> Map<String, Value> {
    pairs
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// Variables for `DataActionGetAttendanceInfo`. `TrimmedToken` is what the
/// shipped data action reads: the AttendanceTaken screen derives it from the
/// route `Token` before the fetch. Sending only `Token` is answered with
/// "token is not valid" even for a freshly scanned code.
fn attendance_info_vars(token: &str, redirect: i64) -> Map<String, Value> {
    vars([
        ("Token", json(token)),
        ("TrimmedToken", json(token)),
        ("Redirect", json(redirect)),
    ])
}

fn json(value: impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Data actions serialize the owning screen model. Reject a variable that the
/// static catalogue does not declare rather than silently dropping it.
pub(crate) fn validate_variables(action: &ActionDef, variables: &Map<String, Value>) -> Result<()> {
    for key in variables.keys() {
        if !action.screen_inputs.iter().any(|v| v == key)
            && !action.screen_variables.iter().any(|v| v == key)
        {
            return Err(Error::Unverified(format!(
                "variable {key:?} is not declared for {} in the static catalogue",
                action.path
            )));
        }
    }
    Ok(())
}

pub(crate) fn field(data: Value, name: &'static str) -> Result<Value> {
    data.get(name)
        .filter(|v| !v.is_null())
        .cloned()
        .ok_or(Error::MissingField(name))
}

fn optional_string(data: &Value, name: &str) -> String {
    data.get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn parse_field<T: DeserializeOwned>(data: Value, name: &'static str) -> Result<T> {
    let value = field(data, name)?;
    serde_json::from_value(value.clone()).map_err(|err| {
        let fields = value.as_object().map(|map| {
            map.iter()
                .map(|(key, value)| format!("{key}={}", json_shape(value)))
                .collect::<Vec<_>>()
                .join(", ")
        });
        Error::Unverified(match fields {
            Some(fields) => format!("{name}: {err}; fields [{fields}]"),
            None => format!("{name}: {err}; shape {}", json_shape(&value)),
        })
    })
}

/// Describe a JSON value without exposing its contents: type, object keys and
/// array length only. Exam contract failures name what the server actually
/// sent so diagnostics never have to guess at the shape from a bare message.
fn json_shape(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(_) => "boolean".to_owned(),
        Value::Number(_) => "number".to_owned(),
        Value::String(text) => format!("string(len {})", text.chars().count()),
        Value::Array(items) => format!("array(len {})", items.len()),
        Value::Object(map) => {
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            format!("object keys [{}]", keys.join(", "))
        }
    }
}

fn exam_shape_error(field: &str, value: &Value, reason: &str) -> Error {
    Error::Unverified(format!("{field}: {reason}; shape {}", json_shape(value)))
}

fn exam_absent_error(field: &str, parent: &Value) -> Error {
    Error::Unverified(format!(
        "{field}: absent; parent shape {}",
        json_shape(parent)
    ))
}

/// Fetch an exam output field, turning absence/null into a diagnostic that
/// names both the field and the parent's shape.
fn exam_field<'a>(data: &'a Value, name: &str, context: &str) -> Result<&'a Value> {
    match data.get(name) {
        Some(value) if !value.is_null() => Ok(value),
        Some(value) => Err(exam_shape_error(
            &format!("{context}.{name}"),
            value,
            "expected a value, got null",
        )),
        None => Err(exam_absent_error(&format!("{context}.{name}"), data)),
    }
}

fn parse_exam_result_data(data: Value) -> Result<ExamResultData> {
    let term = match data.get("Term") {
        Some(Value::String(term)) => term.clone(),
        Some(other) => {
            return Err(exam_shape_error(
                "ExamResult_Data.Term",
                other,
                "expected string",
            ));
        }
        None => return Err(exam_absent_error("ExamResult_Data.Term", &data)),
    };
    let results = data
        .get("ExamResults")
        .ok_or_else(|| exam_absent_error("ExamResult_Data.ExamResults", &data))?;
    let exam_results = parse_exam_results_value(results)?;
    Ok(ExamResultData { term, exam_results })
}

const EXAM_RESULT_RECORD_KEYS: &[&str] = &[
    "Career",
    "ProgramDescription",
    "ExamDateDisplay",
    "CurrGPA",
    "CumGPA",
    "GradGPA",
    "SemCreditsObtained",
    "SemOfStudy",
    "Result",
    "PostingResult",
    "Modules",
];

fn looks_like_exam_result(map: &Map<String, Value>) -> bool {
    EXAM_RESULT_RECORD_KEYS
        .iter()
        .any(|key| map.contains_key(*key))
}

/// Accept every captured encoding of the exam result list: a bare array, the
/// `{ "List": [...] }` wrapper, an empty `{ "List": {} }`, a completely empty
/// object (no results), or one bare record. Reject anything else with the field
/// name and its shape rather than defaulting to "no results".
fn parse_exam_results_value(value: &Value) -> Result<Vec<ExamResultItem>> {
    match value {
        Value::Array(items) => parse_exam_result_items(items, "ExamResults"),
        Value::Object(map) => {
            if map.is_empty() {
                return Ok(Vec::new());
            }
            match map.get("List") {
                Some(Value::Array(items)) => parse_exam_result_items(items, "ExamResults.List"),
                Some(Value::Object(list)) if list.is_empty() => Ok(Vec::new()),
                Some(other) => Err(exam_shape_error(
                    "ExamResults.List",
                    other,
                    "expected an array or an empty object",
                )),
                None if looks_like_exam_result(map) => {
                    parse_exam_result_items(std::slice::from_ref(value), "ExamResults")
                }
                None => Err(exam_shape_error(
                    "ExamResults",
                    value,
                    "object is neither an exam record nor a list wrapper",
                )),
            }
        }
        other => Err(exam_shape_error(
            "ExamResults",
            other,
            "expected an array, an exam record, or a list wrapper",
        )),
    }
}

fn parse_exam_result_items(items: &[Value], field: &str) -> Result<Vec<ExamResultItem>> {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            serde_json::from_value(item.clone()).map_err(|error| {
                Error::Unverified(format!(
                    "{field}[{index}]: {error}; shape {}",
                    json_shape(item)
                ))
            })
        })
        .collect()
}

/// Important notes are supplemental. Their live payload is a record
/// `{Error, ImportantNotesData: {Note}}`; the captured list forms are also
/// accepted. Missing/null/empty means "no notes", never fabricated text.
fn parse_important_notes(data: &Value) -> Result<Vec<ExamImportantNote>> {
    match data.get("ImportantNoteHTML") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => parse_important_note_value(value, "ImportantNoteHTML"),
    }
}

fn parse_important_note_value(value: &Value, field: &str) -> Result<Vec<ExamImportantNote>> {
    match value {
        Value::Null => Ok(Vec::new()),
        // A bare string is injected HTML; keep it as one raw note.
        Value::String(html) => Ok(note_from_html(html.clone())),
        Value::Array(items) => parse_important_note_items(items, field),
        Value::Object(map) => {
            if map.is_empty() {
                return Ok(Vec::new());
            }
            if let Some(list) = map.get("List") {
                return match list {
                    Value::Array(items) => {
                        parse_important_note_items(items, "ImportantNoteHTML.List")
                    }
                    Value::Object(inner) if inner.is_empty() => Ok(Vec::new()),
                    other => Err(exam_shape_error(
                        "ImportantNoteHTML.List",
                        other,
                        "expected an array or an empty object",
                    )),
                };
            }
            if let Some(notes) = map.get("ImportantNotesData") {
                return parse_important_notes_data(notes);
            }
            if map.contains_key("Note") {
                return parse_important_note_items(std::slice::from_ref(value), field);
            }
            // Error-only record: the supplemental notes query failed, so there
            // is no note text to show. The exam results remain usable.
            if map.keys().all(|key| key == "Error") {
                return Ok(Vec::new());
            }
            Err(exam_shape_error(
                field,
                value,
                "object is not a note record, ImportantNotesData wrapper, or list wrapper",
            ))
        }
        other => Err(exam_shape_error(
            field,
            other,
            "expected a string, note record, list, or wrapper object",
        )),
    }
}

fn parse_important_notes_data(value: &Value) -> Result<Vec<ExamImportantNote>> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Object(map) if map.is_empty() => Ok(Vec::new()),
        Value::Object(map) if map.contains_key("Note") => parse_important_note_items(
            std::slice::from_ref(value),
            "ImportantNoteHTML.ImportantNotesData",
        ),
        // Some deployments emit the note list inside ImportantNotesData.
        Value::Object(map) => match map.get("List") {
            Some(Value::Array(items)) => {
                parse_important_note_items(items, "ImportantNoteHTML.ImportantNotesData.List")
            }
            Some(Value::Object(inner)) if inner.is_empty() => Ok(Vec::new()),
            Some(other) => Err(exam_shape_error(
                "ImportantNoteHTML.ImportantNotesData.List",
                other,
                "expected an array or an empty object",
            )),
            None => Err(exam_shape_error(
                "ImportantNoteHTML.ImportantNotesData",
                value,
                "object has neither a Note nor a List field",
            )),
        },
        Value::String(html) => Ok(note_from_html(html.clone())),
        Value::Array(items) => {
            parse_important_note_items(items, "ImportantNoteHTML.ImportantNotesData")
        }
        other => Err(exam_shape_error(
            "ImportantNoteHTML.ImportantNotesData",
            other,
            "expected a note record, string, array, or empty object",
        )),
    }
}

fn parse_important_note_items(items: &[Value], field: &str) -> Result<Vec<ExamImportantNote>> {
    let mut notes = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if item.is_null() {
            continue;
        }
        let note: ExamImportantNote = serde_json::from_value(item.clone()).map_err(|error| {
            Error::Unverified(format!(
                "{field}[{index}]: {error}; shape {}",
                json_shape(item)
            ))
        })?;
        if !note.note.trim().is_empty() {
            notes.push(note);
        }
    }
    Ok(notes)
}

fn note_from_html(html: String) -> Vec<ExamImportantNote> {
    if html.trim().is_empty() {
        Vec::new()
    } else {
        vec![ExamImportantNote {
            note: html,
            ..ExamImportantNote::default()
        }]
    }
}

fn parse_struct<T: DeserializeOwned>(data: Value) -> Result<T> {
    if data.is_null() {
        return Err(Error::Unverified(
            "server returned no data object for a typed convenience method".into(),
        ));
    }
    serde_json::from_value(data).map_err(Error::Json)
}

/// OutSystems record lists may arrive as a JSON array or as a wrapper object.
fn parse_listish<T: DeserializeOwned>(value: Value) -> Result<Vec<T>> {
    if let Some(list) = value.as_array() {
        return list
            .iter()
            .cloned()
            .map(|v| serde_json::from_value(v).map_err(Error::Json))
            .collect();
    }
    for key in ["list", "List", "roles", "Roles", "data", "Data"] {
        if let Some(list) = value.get(key).and_then(Value::as_array) {
            return list
                .iter()
                .cloned()
                .map(|v| serde_json::from_value(v).map_err(Error::Json))
                .collect();
        }
    }
    Err(Error::Unverified(
        "record list is neither an array nor a known list wrapper".into(),
    ))
}

/// Extract a declared output field. Missing/null values are unverified server
/// contracts, never empty defaults — these new app-facing reads fail closed.
fn unverified_field(data: &Value, name: &'static str, label: &str) -> Result<Value> {
    data.get(name)
        .filter(|value| !value.is_null())
        .cloned()
        .ok_or_else(|| {
            Error::Unverified(format!(
                "{label}: missing or null `{name}` in server response"
            ))
        })
}

fn parse_unverified<T: DeserializeOwned>(value: Value, label: &str) -> Result<T> {
    serde_json::from_value(value).map_err(|error| Error::Unverified(format!("{label}: {error}")))
}

fn extract_list<T: DeserializeOwned>(
    data: &Value,
    name: &'static str,
    label: &str,
) -> Result<Vec<T>> {
    let value = unverified_field(data, name, label)?;
    parse_listish(value).map_err(|error| Error::Unverified(format!("{label}: {error}")))
}

fn extract_card(data: &Value) -> Result<CardInfo> {
    let student = parse_unverified(
        unverified_field(data, "StudentInfo", "card_info")?,
        "card_info.StudentInfo",
    )?;
    let time = unverified_field(data, "CurrentDateTime", "card_info")?;
    let current_date_time = time
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            Error::Unverified("card_info: CurrentDateTime is not a non-empty string".into())
        })?
        .to_owned();
    Ok(CardInfo {
        student,
        current_date_time,
    })
}

fn extract_reminder(data: &Value) -> Result<StudentNotificationReminder> {
    parse_unverified(
        unverified_field(data, "NotificationRecord", "home_unread_reminder")?,
        "home_unread_reminder.NotificationRecord",
    )
}

fn acknowledge_inputs(notification_id: i64) -> Value {
    json!({"NotificationId": notification_id})
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn api() -> ApiClient {
        ApiClient::new(PRODUCTION_BASE).unwrap()
    }

    #[test]
    fn anonymous_csrf_and_manual_session() {
        let api = api();
        assert_eq!(api.csrf_for(&api.base), catalogue::ANONYMOUS_CSRF);
        assert!(!api.is_logged_in());
        let api = ApiClient::with_session(PRODUCTION_BASE, "nr2Users=u1...crf=manual-token", None)
            .unwrap();
        assert_eq!(api.csrf_for(&api.base), "manual-token");
        assert!(api.is_logged_in());
        assert_eq!(
            api.cookie_header_for(&api.base).as_deref(),
            Some("nr2Users=u1...crf=manual-token")
        );
    }

    #[test]
    fn caller_cookie_header_replaces_jar_and_binds_csrf() {
        let mut api = api();
        let jar_cookie = reqwest::header::HeaderValue::from_static("nr2Users=jar-1; Path=/");
        api.jar
            .set_cookies(&mut std::iter::once(&jar_cookie), &api.base);
        api.set_cookie_header("nr2Users=web-1...crf=web%2Bcsrf; ASP.NET_SessionId=x");
        assert!(api.has_caller_cookie());
        assert_eq!(
            api.cookie_header_for(&api.base).as_deref(),
            Some("nr2Users=web-1...crf=web%2Bcsrf; ASP.NET_SessionId=x")
        );
        assert_eq!(api.csrf_for(&api.base), "web+csrf");
    }

    #[test]
    fn screen_referer_resolves_against_base_without_double_slash() {
        let mut api = api();
        assert_eq!(api.screen_referer, None);
        api.set_screen_referer("NPGoLogin");
        assert_eq!(
            api.screen_referer.as_deref(),
            Some("https://osapps.np.edu.sg/NPGo/NPGoLogin")
        );
        // Surrounding slashes on the screen segment are trimmed, so a caller
        // cannot produce `.../NPGo//NPGoLogin`.
        api.set_screen_referer("/NPGoLogin/");
        assert_eq!(
            api.screen_referer.as_deref(),
            Some("https://osapps.np.edu.sg/NPGo/NPGoLogin")
        );
        api.set_screen_referer("  ");
        assert_eq!(api.screen_referer, None);
    }

    #[test]
    fn wildcard_never_reaches_the_wire() {
        let module = catalogue::find(GET_USER_SCHEDULE).unwrap();
        let sso = catalogue::find(GET_REQUEST_DOMAIN).unwrap();
        let screen = catalogue::find(DO_LOGIN_MOBILE).unwrap();

        for action in [module, sso, screen] {
            for view in ["*", "  ", ""] {
                assert!(matches!(
                    require_concrete_view(view, action),
                    Err(Error::Unverified(_))
                ));
            }
        }
        assert_eq!(
            require_concrete_view(LOGIN_VIEW, sso).unwrap(),
            "MainFlow.NPGoLogin"
        );
        assert_eq!(
            app_view_for(module),
            Some("MainFlow.Home"),
            "Home schedule must use the caller screen view"
        );
    }

    #[test]
    fn envelope_uses_catalogue_tokens_and_view_name() {
        let api = api();
        let action = api
            .find("screenservices/SingleSignOnMobile/ActionGetToken")
            .unwrap();
        let body = api.build_body(
            action,
            LOGIN_VIEW,
            Some(json!({"Response": "x"})),
            Map::new(),
        );
        let v = serde_json::to_value(body).unwrap();
        assert_eq!(v["versionInfo"]["apiVersion"], action.api_version);
        assert_eq!(
            v["versionInfo"]["moduleVersion"],
            catalogue::MODULE_VERSION_TOKEN
        );
        assert_eq!(v["viewName"], LOGIN_VIEW);
        assert_eq!(v["viewName"], "MainFlow.NPGoLogin");
        assert_ne!(v["viewName"], "*");
        assert_eq!(action.view_name, "*");
        assert_eq!(v["inputParameters"]["Response"], "x");
    }

    #[test]
    fn data_action_envelope_has_no_input_parameters() {
        let api = api();
        let action = api.find(NOTIFICATION_DATA).unwrap();
        let body = api.build_body(
            action,
            action.view_name,
            Some(Value::Null),
            vars([("NotificationId", json(7))]),
        );
        let v = serde_json::to_value(body).unwrap();
        assert!(v.get("inputParameters").is_none());
        assert_eq!(v["screenData"]["variables"]["NotificationId"], 7);
        assert_eq!(v["viewName"], "PCM2.NotificationDetails");
    }

    #[test]
    fn attendance_info_sends_the_route_token_and_trimmed_token() {
        let api = api();
        let action = api.find(ATTENDANCE_INFO).unwrap();
        let variables = attendance_info_vars("scanned-token", 3);
        validate_variables(action, &variables).unwrap();
        let body = api.build_body(action, action.view_name, None, variables);
        let value = serde_json::to_value(body).unwrap();
        let sent = &value["screenData"]["variables"];
        assert_eq!(sent["Token"], "scanned-token");
        assert_eq!(
            sent["TrimmedToken"], "scanned-token",
            "the data action reads the trimmed token"
        );
        assert_eq!(sent["Redirect"], 3);
        assert!(value.get("inputParameters").is_none());
    }

    #[test]
    fn module_attendance_body_matches_the_captured_screen_variables() {
        let api = api();
        let action = api.find(MODULE_ATTENDANCE_LIST).unwrap();
        let variables = vars([
            ("ModuleId", json!("0138451_COTICSF")),
            ("PercentValue", json!(0)),
            ("PeriodRefreshIndex", json!(0)),
            ("_moduleIdInDataFetchStatus", json!(1)),
        ]);
        validate_variables(action, &variables).unwrap();
        let body = api.build_body(action, action.view_name, None, variables);
        let value = serde_json::to_value(body).unwrap();
        assert_eq!(value["viewName"], "ModuleAttendance.ModuleClassList");
        let sent = &value["screenData"]["variables"];
        assert_eq!(sent["ModuleId"], "0138451_COTICSF");
        assert_eq!(sent["PercentValue"], 0);
        assert_eq!(sent["PeriodRefreshIndex"], 0);
        assert_eq!(sent["_moduleIdInDataFetchStatus"], 1);
        assert!(value.get("inputParameters").is_none());
    }

    #[test]
    fn class_details_body_matches_the_captured_class_details_view() {
        let api = api();
        let action = api.find(CLASS_DETAILS).unwrap();
        let variables = vars([
            ("ModuleClassPrimaryKey", json!("class-1")),
            ("StudentRemark", json!("")),
        ]);
        validate_variables(action, &variables).unwrap();
        let body = api.build_body(action, action.view_name, None, variables);
        let value = serde_json::to_value(body).unwrap();
        assert_eq!(value["viewName"], "ModuleAttendance.ClassDetails");
        let sent = &value["screenData"]["variables"];
        assert_eq!(sent["ModuleClassPrimaryKey"], "class-1");
        assert_eq!(sent["StudentRemark"], "");
        assert!(value.get("inputParameters").is_none());
    }

    #[test]
    fn class_staff_body_matches_the_staff_detail_widget() {
        let api = api();
        let action = api.find(CLASS_STAFF).unwrap();
        let variables = vars([
            ("ModuleClassId", json!("class-1")),
            ("ModuleId", json!("module-1")),
        ]);
        validate_variables(action, &variables).unwrap();
        let body = api.build_body(action, "ModuleAttendance.ClassDetails", None, variables);
        let value = serde_json::to_value(body).unwrap();
        assert_eq!(value["viewName"], "ModuleAttendance.ClassDetails");
        let sent = &value["screenData"]["variables"];
        assert_eq!(sent["ModuleClassId"], "class-1");
        assert_eq!(sent["ModuleId"], "module-1");
        assert!(value.get("inputParameters").is_none());
    }

    #[test]
    fn timetable_tests_and_oal_requests_use_the_timetable_view() {
        let api = api();
        for path in [SYNC_STUDENT_TESTS, GET_OAL_CLASSES] {
            let action = api.find(path).unwrap();
            assert_eq!(app_view_for(action), Some("MainFlow.Timetable"));
            let body = api.build_body(action, "MainFlow.Timetable", Some(json!({})), Map::new());
            let value = serde_json::to_value(body).unwrap();
            assert_eq!(value["viewName"], "MainFlow.Timetable", "{path}");
            assert_eq!(value["versionInfo"]["apiVersion"], action.api_version);
            assert_eq!(value["inputParameters"], json!({}), "{path}");
            assert!(value.get("screenData").is_none(), "{path}");
        }
    }

    #[test]
    fn undeclared_variable_is_rejected() {
        let api = api();
        let action = api.find(NOTIFICATION_LIST).unwrap();
        assert!(validate_variables(action, &vars([("Bogus", json(1))])).is_err());
        assert!(validate_variables(action, &vars([("MaxRecords", json(1))])).is_ok());
    }

    #[test]
    fn response_status_mapping_is_typed() {
        let api = api();
        let json_type = "application/json; charset=UTF-8";
        assert!(matches!(
            api.parse_response(404, json_type, "{}".into()),
            Err(Error::ViewChanged { .. })
        ));
        assert!(matches!(
            api.parse_response(500, "text/plain", "oops".into()),
            Err(Error::HttpStatus(500, _))
        ));
        assert!(matches!(
            api.parse_response(200, json_type, r#"{"data":{"ok":1}}"#.into()),
            Ok(v) if v["ok"] == 1
        ));
        // A JSON 503 is parsed like any other envelope (version checks skipped),
        // exactly as OutSystems.js does. The request token travels in the
        // OutSystems-Request-Token header, not in `data`.
        let suspended =
            api.parse_response(503, json_type, r#"{"data":{"RequestToken":"abc"}}"#.into());
        assert!(matches!(suspended, Ok(ref v) if v["RequestToken"] == "abc"));
        let exception_503 = api.parse_response(
            503,
            json_type,
            r#"{"exception":{"message":"busy","code":"E"}}"#.into(),
        );
        assert!(matches!(
            exception_503,
            Err(Error::Server { ref message, .. }) if message == "busy"
        ));
    }

    #[test]
    fn bounded_request_reports_a_typed_timeout() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = ApiClient::with_timeout(PRODUCTION_BASE, Duration::from_millis(1)).unwrap();
        // No server is contacted: the outer deadline alone must produce the
        // typed error within the bound.
        let error = rt
            .block_on(client.bounded("timeout-test", async {
                std::future::pending::<Result<Value>>().await
            }))
            .unwrap_err();
        assert!(matches!(
            error,
            Error::RequestTimeout { ref action, millis }
                if action == "timeout-test" && millis == 1
        ));
    }

    #[test]
    fn request_token_is_a_fresh_poll_key() {
        let first = SuspendedRequest::new();
        let second = SuspendedRequest::new();
        assert_ne!(first.request_token, second.request_token);
        assert!(
            first
                .poll_path()
                .starts_with(crate::protocol::SUSPENDED_POLL_PATH)
        );
    }

    #[test]
    fn suspended_poll_request_carries_session_headers() {
        use crate::protocol::SUSPENDED_POLL_TIMEOUT_MS;
        let request = SuspendedRequest {
            request_token: "tok".to_owned(),
        };
        let client =
            ApiClient::with_session(PRODUCTION_BASE, "nr2Users=u1...crf=csrf-1", None).unwrap();
        let built = client.build_suspended_poll_request(&request).unwrap();
        assert_eq!(
            built.url().as_str(),
            "https://osapps.np.edu.sg/NPGo/moduleservices/checkrequestsuspended?requestToken=tok"
        );
        assert_eq!(built.headers()[COOKIE], "nr2Users=u1...crf=csrf-1");
        assert_eq!(built.headers()[CSRF_HEADER], "csrf-1");
        assert!(
            !built.headers().contains_key(CLIENT_ENV_HEADER),
            "captured polls do not send OutSystems-client-env"
        );
        assert_eq!(built.headers()[CONTENT_TYPE], JSON_CONTENT_TYPE);
        assert_eq!(
            built.timeout(),
            Some(&Duration::from_millis(SUSPENDED_POLL_TIMEOUT_MS))
        );

        let anonymous = api();
        let built = anonymous.build_suspended_poll_request(&request).unwrap();
        assert!(built.headers().get(COOKIE).is_none());
        assert_eq!(built.headers()[CSRF_HEADER], catalogue::ANONYMOUS_CSRF);
    }

    #[test]
    fn module_token_extraction() {
        assert_eq!(
            ApiClient::module_version_from_manifest(&json!({"manifest": {"versionToken": "v2"}}))
                .as_deref(),
            Some("v2")
        );
        assert_eq!(
            ApiClient::module_version_from_manifest(&json!({"versionToken": "v3"})).as_deref(),
            Some("v3")
        );
    }

    #[test]
    fn listish_parsing_is_tolerant() {
        let list: Vec<Notification> =
            parse_listish(json!({"list": [{"Id": 1, "Title": "t"}]})).unwrap();
        assert_eq!(list[0].id, 1);
        assert!(matches!(
            parse_listish::<Notification>(json!({"unexpected": 1})),
            Err(Error::Unverified(_))
        ));
    }

    fn exam_item() -> Value {
        json!({
            "Career": "FT",
            "ProgramDescription": "CSF",
            "CurrGPA": "3.3000",
            "Modules": {"List": [{
                "ModuleID": "011800",
                "ModuleName": "ETHICAL HACKING",
                "Grade": "B+"
            }]}
        })
    }

    fn exam_data(results: Value) -> Value {
        json!({
            "Term": "April Semester 2026",
            "ExamResults": results
        })
    }

    #[test]
    fn exam_result_data_accepts_wrapped_and_bare_result_lists() {
        for results in [
            json!({"List": [exam_item()]}),
            json!([exam_item()]),
            exam_item(),
        ] {
            let parsed = parse_exam_result_data(exam_data(results)).unwrap();

            assert_eq!(parsed.term, "April Semester 2026");
            assert_eq!(parsed.exam_results.len(), 1);
            assert_eq!(parsed.exam_results[0].career, "FT");
            assert_eq!(parsed.exam_results[0].curr_gpa, "3.3000");
            assert_eq!(parsed.exam_results[0].modules.len(), 1);
            assert_eq!(parsed.exam_results[0].modules[0].module_id, "011800");
        }
    }

    #[test]
    fn exam_result_data_treats_empty_shapes_as_no_results() {
        for results in [json!({}), json!({"List": {}}), json!({"List": []})] {
            let parsed = parse_exam_result_data(exam_data(results)).unwrap();
            assert!(parsed.exam_results.is_empty());
        }
    }

    #[test]
    fn exam_result_data_errors_name_the_field_and_shape() {
        let error = parse_exam_result_data(exam_data(json!({"Unexpected": []}))).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("ExamResults"));
        assert!(message.contains("object keys [Unexpected]"));

        let error = parse_exam_result_data(json!({"Term": 7, "ExamResults": []})).unwrap_err();
        assert!(error.to_string().contains("ExamResult_Data.Term"));

        let error = parse_exam_result_data(json!({"Term": "T"})).unwrap_err();
        assert!(error.to_string().contains("ExamResult_Data.ExamResults"));
        assert!(error.to_string().contains("absent"));
    }

    #[test]
    fn important_notes_accept_live_and_list_encodings() {
        for data in [
            json!({}),
            json!({"ImportantNoteHTML": null}),
            json!({"ImportantNoteHTML": {}}),
            json!({"ImportantNoteHTML": {"List": {}}}),
            json!({"ImportantNoteHTML": {
                "Error": {"ErrorMessage": "", "hasError": false},
                "ImportantNotesData": {"Note": ""}
            }}),
        ] {
            assert!(parse_important_notes(&data).unwrap().is_empty(), "{data}");
        }

        for (data, expected) in [
            (
                json!({"ImportantNoteHTML": "<p>Read this</p>"}),
                "<p>Read this</p>",
            ),
            (
                json!({"ImportantNoteHTML": {"ImportantNotesData": {"Note": "Read this"}}}),
                "Read this",
            ),
            (
                json!({"ImportantNoteHTML": [{"Note": "Read this"}]}),
                "Read this",
            ),
            (
                json!({"ImportantNoteHTML": {"List": [{"Note": "Read this"}]}}),
                "Read this",
            ),
            (
                json!({"ImportantNoteHTML": {"Note": "Read this"}}),
                "Read this",
            ),
        ] {
            let notes = parse_important_notes(&data).unwrap();
            assert_eq!(notes.len(), 1, "{data}");
            assert_eq!(notes[0].note, expected);
        }

        let notes = parse_important_notes(&json!({
            "ImportantNoteHTML": [{"Note": "first"}, {"Note": "second"}]
        }))
        .unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[1].note, "second");
    }

    #[test]
    fn important_notes_errors_name_the_field_and_shape() {
        let error =
            parse_important_notes(&json!({"ImportantNoteHTML": {"Unexpected": 1}})).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("ImportantNoteHTML"));
        assert!(message.contains("object keys [Unexpected]"));
    }

    #[test]
    fn typed_output_wrappers_use_inline_fixtures() {
        let schedule: Vec<ClassInfo> = extract_list(
            &json!({"List": [{"PrimaryKey": "p1", "Subject": "Math"}]}),
            "List",
            "user_schedule",
        )
        .unwrap();
        assert_eq!(schedule[0].primary_key, "p1");
        assert!(matches!(
            extract_list::<ClassInfo>(&json!({"Other": []}), "List", "user_schedule"),
            Err(Error::Unverified(_))
        ));

        let modules: Vec<ModuleListEntry> = extract_list(
            &json!({"Modules": [{"ModulePrimaryKey": "m1", "Description": "Math"}]}),
            "Modules",
            "module_list",
        )
        .unwrap();
        assert_eq!(modules[0].module_primary_key, "m1");

        let card = extract_card(&json!({
            "StudentInfo": {"StudentId": "s1", "Name": "Ada", "StudentPhoto": "aGk="},
            "CurrentDateTime": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(card.student.student_id, "s1");
        assert_eq!(card.current_date_time, "2026-01-01T00:00:00Z");
        assert!(extract_card(&json!({"StudentInfo": {"StudentId": "s1"}})).is_err());

        let reminder = extract_reminder(&json!({
            "NotificationRecord": {
                "NotificationTypeLabel": "Reminder", "NotificationId": 7,
                "IsBlockedNPGo": false, "ShowPopup": true, "HasUnreadNotification": true
            }
        }))
        .unwrap();
        assert_eq!(reminder.notification_id, 7);
        assert!(reminder.show_popup && reminder.has_unread_notification);
        assert!(extract_reminder(&json!({"Wrong": {}})).is_err());

        assert_eq!(acknowledge_inputs(9), json!({"NotificationId": 9}));
    }

    #[test]
    fn home_reminder_parses_live_envelope_with_string_or_number_id() {
        // Live response: DataActionGetUnreadNotificationForReminder returns
        // `NotificationRecord.NotificationId` as the string "0" on at least one
        // account. Both wire forms must produce the same typed value.
        for id in [json!("0"), json!(0)] {
            let reminder = extract_reminder(&json!({
                "NotificationRecord": {
                    "NotificationTypeLabel": "Reminder",
                    "NotificationId": id,
                    "IsBlockedNPGo": false,
                    "ShowPopup": true,
                    "HasUnreadNotification": false
                }
            }))
            .unwrap();
            assert_eq!(reminder.notification_id, 0);
            assert!(reminder.show_popup && !reminder.has_unread_notification);
        }

        let error = extract_reminder(&json!({
            "NotificationRecord": {"NotificationId": "not-a-number"}
        }))
        .unwrap_err();
        assert!(
            matches!(&error, Error::Unverified(message)
                if message.starts_with("home_unread_reminder.NotificationRecord")
                    && message.contains("non-numeric string")),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn session_probe_rejects_empty_cookie_without_network() {
        assert!(matches!(
            session_probe(PRODUCTION_BASE, "   ", None).await,
            Err(Error::Unverified(_))
        ));
    }
}
