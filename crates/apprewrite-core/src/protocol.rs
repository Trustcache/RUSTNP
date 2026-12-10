//! OutSystems 11 Reactive screen-service protocol.
//!
//! Evidence: `api-catalogue.json` (`responseEnvelope`, `screenDataNote`) and the
//! shipped `OutSystems.js`; no live server was contacted.
//! The runtime omits `inputParameters` for data actions and
//! sends only `screenData.variables`; server actions use `inputParameters`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};

pub const CONTENT_TYPE: &str = "application/json; charset=UTF-8";
pub const CSRF_HEADER: &str = "X-CSRFToken";
pub const LOCALE_HEADER: &str = "OutSystems-locale";
pub const CLIENT_ENV_HEADER: &str = "OutSystems-client-env";
pub const CLIENT_ENV_VALUE: &str = "native";
/// A plain in-app WebView is not the OutSystems native shell (`OutSystemsApp`
/// UA) and is top-level, so the shipped `OutSystemsManifestLoader` sends
/// `browser`. Adopted web sessions must use the same value: `native` selects
/// the mobile-session validation path, which does not resolve web roles.
pub const CLIENT_ENV_BROWSER: &str = "browser";
pub const DEVICE_UUID_HEADER: &str = "OutSystems-device-uuid";
/// The runtime sets `OutSystems-Request-Token` on a POST and uses its value as
/// the `requestToken` of `checkrequestsuspended` (OutSystems.js `m`/`g`). The
/// response body is never used to carry that token.
pub const REQUEST_TOKEN_HEADER: &str = "OutSystems-Request-Token";
/// Tracing is disabled in the shipped manifest (`hasTracingEnabled: false`).
pub const REQUEST_KEY_HEADER: &str = "x-screen-requestkey";
pub const SUSPENDED_POLL_PATH: &str = "moduleservices/checkrequestsuspended";
pub const SUSPENDED_POLL_TIMEOUT_MS: u64 = 10_000;
/// Bounded poll budget: the runtime polls every second, but a hint that never
/// resolves must not keep the worker busy indefinitely.
pub const SUSPENDED_POLL_MAX_ATTEMPTS: u32 = 3;
pub const SUSPENDED_POLL_INTERVAL_MS: u64 = 1_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo<'a> {
    pub module_version: &'a str,
    pub api_version: &'a str,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ScreenData {
    pub variables: Map<String, Value>,
}

/// Exact wire envelope. `client_variables` is optional in the shipped runtime
/// and omitted unless a screen supplies it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestBody<'a> {
    pub version_info: VersionInfo<'a>,
    pub view_name: &'a str,
    /// Some(..) for server actions; None (omitted) for data actions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_parameters: Option<Value>,
    /// Data actions always carry `screenData`, including an empty
    /// `variables` object. Omitting it for actions without screen variables
    /// (for example OutstandingBalance) makes the server reject the request
    /// with HTTP 400 "Failed to parse JSON request content". Server actions
    /// omit it, matching the captured wire shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_data: Option<ScreenData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_variables: Option<Value>,
}

impl<'a> RequestBody<'a> {
    pub fn server(
        version_info: VersionInfo<'a>,
        view_name: &'a str,
        inputs: Value,
        client_variables: Option<Value>,
    ) -> Self {
        Self {
            version_info,
            view_name,
            input_parameters: Some(inputs),
            screen_data: None,
            client_variables,
        }
    }

    pub fn data(
        version_info: VersionInfo<'a>,
        view_name: &'a str,
        variables: Map<String, Value>,
        client_variables: Option<Value>,
    ) -> Self {
        Self {
            version_info,
            view_name,
            input_parameters: None,
            screen_data: Some(ScreenData { variables }),
            client_variables,
        }
    }
}

/// The five client variables listed in `api-catalogue.json` → `auth`. They are
/// screen/session state, never secrets; absent values are omitted from the wire.
#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ClientVariables {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub AttendanceToken: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub AcceptanceLetterDownloaded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub IsDataAdmin: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub Username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub NPGo_NeedUpdate: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionResponse {
    #[serde(default)]
    pub has_module_version_changed: bool,
    #[serde(default)]
    pub has_api_version_changed: bool,
    #[serde(default)]
    pub is_auto_upgrade_disabled: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Envelope {
    #[serde(default)]
    pub data: Option<Value>,
    #[serde(default)]
    pub exception: Option<Value>,
    #[serde(default, rename = "versionInfo")]
    pub version_info: Option<VersionResponse>,
}

impl Envelope {
    /// Version changes are only fatal when *both* flags are set; the runtime
    /// auto-upgrades on a module-only change and treats 404 as a view change.
    pub fn version_changed(&self) -> Option<(bool, bool)> {
        self.version_info.as_ref().and_then(|v| {
            (v.has_module_version_changed && v.has_api_version_changed)
                .then_some((v.has_module_version_changed, v.has_api_version_changed))
        })
    }

    pub fn into_data(self) -> Result<Value> {
        if let Some((module_changed, api_changed)) = self.version_changed() {
            return Err(Error::ViewChanged {
                module_changed,
                api_changed,
            });
        }
        if let Some(exception) = self.exception.filter(|v| !v.is_null()) {
            return Err(Error::from_outystems_exception(exception));
        }
        Ok(self.data.unwrap_or(Value::Null))
    }
}

/// Percent-decode a token exactly once: `%XX` escapes become UTF-8, while `+`
/// is left untouched (form decoding would turn it into a space). Malformed
/// escapes fail closed. The raw `Cookie` header is never decoded — only the
/// extracted `crf` token passed here is.
fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = *bytes.get(i + 1)?;
            let lo = *bytes.get(i + 2)?;
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            decoded.push(hex(hi)? << 4 | hex(lo)?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Locate the `crf` field inside an already-decoded `nr2Users` value. The
/// decoded value is a `;`-separated list (`crf=…;uid=…;unm=…`), so the token
/// ends at the next `;`, never at the end of the cookie header value.
fn crf_field(value: &str) -> Option<&str> {
    let index = value.find("crf=")?;
    let rest = &value[index + "crf=".len()..];
    let end = rest.find(';').unwrap_or(rest.len());
    let token = rest[..end].trim();
    (!token.is_empty()).then_some(token)
}

/// Extract `X-CSRFToken` from a `Cookie` header.
///
/// The `nr2Users` user cookie is preferred (it is `nr2 + userProviderName`,
/// i.e. `nr2Users` for NPGo); an anonymous `nr1Users` cookie is never used. A
/// standalone `crf=` cookie is accepted only when `nr2Users` is absent.
///
/// The `nr2Users` cookie value is percent-decoded **exactly once** before the
/// `crf` field is extracted: the live Chrome cookie encodes both the key and
/// the `;` separators (`crf%3D…%3Buid%3D…`), so extracting first would append
/// the remaining fields to the token. `+` is a literal token character and is
/// preserved. The Cookie header itself is transported verbatim; only this
/// header value is decoded.
pub fn csrf_from_cookie(cookie: &str) -> Option<String> {
    let mut user_value = None;
    let mut standalone_token = None;
    for pair in cookie.split(';') {
        let pair = pair.trim();
        if user_value.is_none() {
            if let Some(value) = pair.strip_prefix("nr2Users=") {
                user_value = Some(value);
            }
        }
        if standalone_token.is_none() {
            if let Some(value) = pair.strip_prefix("crf=") {
                standalone_token = Some(value);
            }
        }
    }

    let token = match user_value {
        Some(value) => {
            let decoded = decode_uri_component(value)?;
            crf_field(&decoded)?.to_owned()
        }
        None => {
            let decoded = decode_uri_component(standalone_token?)?;
            decoded.trim().to_owned()
        }
    };
    (!token.is_empty()).then_some(token)
}

/// True when a content type is JSON, including the 503 suspended-request case
/// which the runtime parses without version checks.
pub fn is_json_content_type(value: &str) -> bool {
    value
        .split(';')
        .next()
        .map(|s| s.trim().eq_ignore_ascii_case("application/json"))
        .unwrap_or(false)
}

/// A suspended long-running request. OutSystems.js generates the token itself
/// (`d().toString()`), sends it in `OutSystems-Request-Token`, and polls
/// `checkrequestsuspended?requestToken=<token>` while the original POST is
/// still open. The 503 body is *not* a token envelope: it is parsed like any
/// other response envelope. `from_response` is retained only as a fail-closed
/// adapter for servers that echo a token in `data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuspendedRequest {
    pub request_token: String,
}

impl Default for SuspendedRequest {
    fn default() -> Self {
        Self::new()
    }
}

impl SuspendedRequest {
    /// Allocate a token for an outgoing POST. No `rand` dependency: the value
    /// is unique per process/request, which is all the poll key requires.
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or_default();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self {
            request_token: format!("{nanos:x}-{seq:x}"),
        }
    }

    pub fn from_response(value: &Value) -> Result<Self> {
        for key in ["RequestToken", "requestToken", "request_token"] {
            if let Some(token) = value.get(key).and_then(Value::as_str) {
                if !token.is_empty() {
                    return Ok(Self {
                        request_token: token.to_owned(),
                    });
                }
            }
        }
        Err(Error::Unverified(
            "503 JSON body has no statically known request token field; see api-catalogue.json responseEnvelope.suspendedRequestPolling".into(),
        ))
    }

    pub fn poll_path(&self) -> String {
        format!("{SUSPENDED_POLL_PATH}?requestToken={}", self.request_token)
    }
}

/// The response of `checkrequestsuspended` is not present in the shipped
/// bundle. Return the raw JSON with a typed status only when a known field is
/// found; otherwise fail closed instead of guessing completion.
#[derive(Debug, Clone, PartialEq)]
pub enum SuspendedStatus {
    Pending(Value),
    Completed(Value),
}

impl SuspendedStatus {
    pub fn from_value(value: Value) -> Result<Self> {
        for key in ["IsSuspended", "isSuspended", "Suspended", "suspended"] {
            if let Some(flag) = value.get(key).and_then(Value::as_bool) {
                return Ok(if flag {
                    Self::Pending(value)
                } else {
                    Self::Completed(value)
                });
            }
        }
        for key in ["IsCompleted", "isCompleted", "Completed", "completed"] {
            if let Some(flag) = value.get(key).and_then(Value::as_bool) {
                return Ok(if flag {
                    Self::Completed(value)
                } else {
                    Self::Pending(value)
                });
            }
        }
        Err(Error::Unverified(
            "checkrequestsuspended response shape is not in the shipped bundle; cannot decide completion (bounded poll stops here rather than hanging)".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_and_decodes_csrf_from_user_cookie_value() {
        assert_eq!(
            csrf_from_cookie("nr2Users=u1%3D...crf=abc%2B123; other=x").as_deref(),
            Some("abc+123")
        );
        assert_eq!(
            csrf_from_cookie("nr2Users=u1...crf=token").as_deref(),
            Some("token")
        );
        assert_eq!(csrf_from_cookie("nr2Users=u1...crf="), None);
    }

    #[test]
    fn decodes_anonymous_token_shape_from_user_cookie() {
        assert_eq!(
            csrf_from_cookie("nr2Users=uid%3D1...crf=T6C%2B9iB49TLra4jEsMeSckDMNhQ%3D").as_deref(),
            Some("T6C+9iB49TLra4jEsMeSckDMNhQ=")
        );
        assert_eq!(
            csrf_from_cookie("nr2Users=uid%3D1...crf=BYulObTFjGn7BCuBLCBiCi0Y%2FIo%3D").as_deref(),
            Some("BYulObTFjGn7BCuBLCBiCi0Y/Io=")
        );
        // `+` is not a space in cookie values; decodeURIComponent leaves it.
        assert_eq!(
            csrf_from_cookie("nr2Users=uid...crf=plain%2Btoken").as_deref(),
            Some("plain+token")
        );
    }

    #[test]
    fn decodes_encoded_crf_key_and_token_exactly_once() {
        // The saved browser session stores the key as `crf%3D`, not `crf=`.
        assert_eq!(
            csrf_from_cookie("nr2Users=crf%3Dabc%2B123%2Fxyz%3D").as_deref(),
            Some("abc+123/xyz=")
        );
        // `%252F` must decode once to the literal `%2F`, never twice to `/`.
        assert_eq!(
            csrf_from_cookie("nr2Users=crf%3Dabc%252Fdef").as_deref(),
            Some("abc%2Fdef")
        );
        // A literal `+` is a token character; form-style decoding must not
        // turn it into a space.
        assert_eq!(
            csrf_from_cookie("nr2Users=crf%3Dplain+token").as_deref(),
            Some("plain+token")
        );
        assert_eq!(
            csrf_from_cookie("crf=plain+token").as_deref(),
            Some("plain+token")
        );
    }

    #[test]
    fn live_chrome_cookie_encodes_the_crf_key_and_field_separators() {
        // The live browser cookie stores the whole value percent-encoded:
        // `crf%3Dtoken%3Buid%3D…%3Bunm%3D…`. Decode the value first, then take
        // the field up to the decoded `;`; extracting before decoding would
        // append the remaining fields.
        assert_eq!(
            csrf_from_cookie("nr2Users=crf%3Dtok%2B1%3D%3Buid%3D123%3Bunm%3Dname; other=x")
                .as_deref(),
            Some("tok+1=")
        );
    }

    #[test]
    fn malformed_percent_escape_fails_closed() {
        assert_eq!(csrf_from_cookie("nr2Users=uid...crf=%ZZ"), None);
        assert_eq!(csrf_from_cookie("nr2Users=uid...crf=%2"), None);
    }

    #[test]
    fn falls_back_to_standalone_csrf_cookie_only_without_user_cookie() {
        assert_eq!(csrf_from_cookie("crf=token").as_deref(), Some("token"));
        assert_eq!(
            csrf_from_cookie("crf=abc%2B123").as_deref(),
            Some("abc+123")
        );
        assert_eq!(
            csrf_from_cookie("ASP.NET_SessionId=x; crf=token; other=y").as_deref(),
            Some("token")
        );
        // The user cookie is present but has no crf: do not use an unrelated
        // standalone cookie or the anonymous nr1Users value instead.
        assert_eq!(csrf_from_cookie("nr2Users=u1; crf=standalone"), None);
        assert_eq!(csrf_from_cookie("nr1Users=anon...crf=anon"), None);
    }

    #[test]
    fn user_cookie_crf_wins_over_anonymous_nr1_users_crf() {
        let header = "ASP.NET_SessionId=s; nr1Users=...crf=anonymous; nr2Users=...crf=real";
        assert_eq!(csrf_from_cookie(header).as_deref(), Some("real"));
    }

    #[test]
    fn user_cookie_crf_is_url_decoded_like_the_runtime() {
        let header = "nr2Users=u1%3D...crf=a%2Bb%3Dc%3D";
        assert_eq!(csrf_from_cookie(header).as_deref(), Some("a+b=c="));
    }

    #[test]
    fn serializes_camel_case_envelope() {
        let body = RequestBody::server(
            VersionInfo {
                module_version: "m",
                api_version: "a",
            },
            "*",
            json!({"DeviceType": "android"}),
            None,
        );
        let v = serde_json::to_value(&body).unwrap();
        assert_eq!(v["versionInfo"]["moduleVersion"], "m");
        assert_eq!(v["versionInfo"]["apiVersion"], "a");
        assert_eq!(v["viewName"], "*");
        assert_eq!(v["inputParameters"]["DeviceType"], "android");
        assert!(
            v.get("screenData").is_none(),
            "captured server actions omit screenData when there are no variables"
        );
        assert!(v.get("clientVariables").is_none());
    }

    #[test]
    fn data_action_without_variables_still_sends_screen_data() {
        let body = RequestBody::data(
            VersionInfo {
                module_version: "m",
                api_version: "a",
            },
            "PCM2.OutstandingBalance",
            Map::new(),
            None,
        );
        let v = serde_json::to_value(&body).unwrap();
        assert!(v.get("inputParameters").is_none());
        assert_eq!(v["screenData"], json!({"variables": {}}));
    }

    #[test]
    fn data_action_omits_input_parameters() {
        let body = RequestBody::data(
            VersionInfo {
                module_version: "m",
                api_version: "a",
            },
            "PCM2.NotificationDetails",
            [("NotificationId".to_owned(), json!(7))]
                .into_iter()
                .collect(),
            None,
        );
        let v = serde_json::to_value(&body).unwrap();
        assert!(v.get("inputParameters").is_none());
        assert_eq!(v["screenData"]["variables"]["NotificationId"], 7);
    }

    #[test]
    fn envelope_maps_exceptions_and_version_changes() {
        let envelope: Envelope = serde_json::from_value(json!({
            "exception": {"message": "bad", "code": "E1"},
            "versionInfo": {"hasModuleVersionChanged": true, "hasApiVersionChanged": false}
        }))
        .unwrap();
        assert!(matches!(
            envelope.into_data(),
            Err(Error::Server { code, .. }) if code.as_deref() == Some("E1")
        ));
        let envelope: Envelope = serde_json::from_value(json!({
            "data": 1,
            "versionInfo": {"hasModuleVersionChanged": true, "hasApiVersionChanged": true}
        }))
        .unwrap();
        assert!(matches!(
            envelope.into_data(),
            Err(Error::ViewChanged { .. })
        ));
        let envelope: Envelope = serde_json::from_value(json!({"data": {"ok": true}})).unwrap();
        assert_eq!(envelope.into_data().unwrap(), json!({"ok": true}));
    }

    #[test]
    fn suspended_helpers_fail_closed() {
        let request = SuspendedRequest::from_response(&json!({"RequestToken": "abc"})).unwrap();
        assert_eq!(
            request.poll_path(),
            "moduleservices/checkrequestsuspended?requestToken=abc"
        );
        assert!(matches!(
            SuspendedRequest::from_response(&json!({"unknown": 1})),
            Err(Error::Unverified(_))
        ));
        assert!(matches!(
            SuspendedStatus::from_value(json!({"IsSuspended": true})),
            Ok(SuspendedStatus::Pending(_))
        ));
        assert!(matches!(
            SuspendedStatus::from_value(json!({"weird": true})),
            Err(Error::Unverified(_))
        ));
    }

    #[test]
    fn json_content_type_checks() {
        assert!(is_json_content_type("application/json; charset=UTF-8"));
        assert!(!is_json_content_type("text/html"));
    }
}
