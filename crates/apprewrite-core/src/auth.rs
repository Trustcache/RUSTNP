//! Authentication flow reconstructed from `NPGo.MainFlow.NPGoLogin` and
//! `SingleSignOnMobile`.
//!
//! This module deliberately does not perform browser interaction. The platform
//! layer opens the IdP URL and hands the raw callback string back; these
//! functions only build and inspect the server requests. Request builders are
//! pure so tests can verify tokens/keys without a network.

use serde_json::{Map, Value, json};

use crate::api::{ApiClient, LOGIN_VIEW};
use crate::error::{Error, Result};
use crate::model::{LoginScreenData, Redirect, RedirectInfo};

pub const GET_REQUEST_DOMAIN: &str = "screenservices/SingleSignOnMobile/ActionGetRequestDomain";
pub const GET_TOKEN: &str = "screenservices/SingleSignOnMobile/ActionGetToken";
pub const GET_UNIFIED_LOGIN_URL: &str =
    "screenservices/NPGo/MainFlow/NPGoLogin/ActionUser_GetUnifiedLoginUrl";
/// App-facing name from the SSO brokering contract; same catalogue path as
/// [`GET_UNIFIED_LOGIN_URL`], not a second literal.
pub const UNIFIED_LOGIN_URL: &str = GET_UNIFIED_LOGIN_URL;
pub const DO_LOGIN_MOBILE: &str = "screenservices/NPGo/MainFlow/NPGoLogin/ActionDoLoginMobile";
pub const DO_BIO_LOGIN: &str = "screenservices/NPGo/MainFlow/NPGoLogin/ActionDoBioLogin_JWT2";
pub const REDIRECTION: &str = "screenservices/NPGo/MainFlow/SSORedirect/DataActionRedirection";
pub const LOGIN_SCREEN_DATA: &str = "screenservices/NPGo/MainFlow/NPGoLogin/DataActionGetData";
pub const TOGGLE_BIOMETRICS: &str = "screenservices/NPGo/ActionToggleBiometrics";
pub const DO_LOGOUT: &str = "screenservices/NPGo/ActionDoLogout";
pub const DO_LOGOUT_MOBILE: &str = "screenservices/NPGo/ActionDoLogoutMobile";
pub const UNIFIED_LOGOUT_URL: &str = "screenservices/NPGo/ActionUser_GetUnifiedLogoutUrl";

/// The shipped app owns `sg.edu.np.npgo`; a separate APK needs its own scheme.
/// A custom-tab callback may be rejected by the IdP.
pub const ORIGINAL_CALLBACK_SCHEME: &str = "sg.edu.np.npgo";
pub const PORT_CALLBACK_SCHEME: &str = "com.apprewrite.npgo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoStart {
    pub domain: String,
    pub callback_url: String,
    pub login_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BioLoginOutcome {
    pub is_success: bool,
    pub is_extension_required: bool,
    pub extension_bio_info_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiometricEnrolment {
    pub date_time: String,
    pub bio_info_json: String,
}

// Pure request builders (no HTTP) -------------------------------------------

pub fn callback_url(scheme: &str, domain: &str) -> String {
    format!("{scheme}://{domain}")
}

pub fn domain_request() -> Value {
    json!({})
}

pub fn login_url_request(callback_url: &str, tool_name: &str) -> Value {
    json!({"OriginalUrl": callback_url, "ToolName": tool_name})
}

pub fn token_request(response: &str) -> Value {
    json!({"Response": response})
}

pub fn login_request(token: &str) -> Value {
    json!({"Token": token})
}

pub fn bio_login_request(bio_info_json: &str) -> Value {
    json!({"BioInfoJson": bio_info_json})
}

pub fn toggle_request(device_id: &str, enable: bool) -> Value {
    json!({"In_DeviceId": device_id, "IsEnable": enable})
}

pub fn logout_url_request(original_url: &str) -> Value {
    json!({"OriginalUrl": original_url})
}

pub fn redirection_variables(entry: i64, device_id: &str) -> Map<String, Value> {
    [
        ("Entry".to_owned(), json!(entry)),
        ("DeviceId".to_owned(), json!(device_id)),
    ]
    .into_iter()
    .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn login_variables(
    message: &str,
    device_id: &str,
    is_sso_configured: bool,
    is_biometrics_enabled: bool,
    device_type: &str,
    retry_no: i64,
    version_no: &str,
) -> Map<String, Value> {
    [
        ("Message".to_owned(), json!(message)),
        ("DeviceId".to_owned(), json!(device_id)),
        ("IsSSOAuthConfigured".to_owned(), json!(is_sso_configured)),
        (
            "IsBiometricsEnabled".to_owned(),
            json!(is_biometrics_enabled),
        ),
        ("DeviceType".to_owned(), json!(device_type)),
        ("RetryNo".to_owned(), json!(retry_no)),
        ("VersionNo".to_owned(), json!(version_no)),
    ]
    .into_iter()
    .collect()
}

// Server flows ---------------------------------------------------------------

/// Steps 1–3 of the observed SSO flow: request domain, build callback, ask the
/// server for the IdP authorize URL. The caller decides which callback scheme
/// the platform can actually receive.
///
/// Both actions declare `viewName: "*"` in the static catalogue. Sending that
/// literal is rejected by the live server ("No role validation found"), so the
/// verified public login view is passed explicitly here. No client-wide view
/// default is set. The returned `login_url` is absolute; relative server URLs
/// resolve against the client's base.
pub async fn prepare_sso(
    api: &ApiClient,
    callback_override: Option<String>,
    tool_name: &str,
) -> Result<SsoStart> {
    let domain_out = api
        .server_action_in_view(LOGIN_VIEW, GET_REQUEST_DOMAIN, domain_request())
        .await?;
    let domain = domain_out
        .get("Domain")
        .and_then(Value::as_str)
        .ok_or(Error::MissingField("Domain"))?
        .to_owned();

    let callback_url =
        callback_override.unwrap_or_else(|| callback_url(PORT_CALLBACK_SCHEME, &domain));

    let login_out = api
        .server_action_in_view(
            LOGIN_VIEW,
            GET_UNIFIED_LOGIN_URL,
            login_url_request(&callback_url, tool_name),
        )
        .await?;
    let login_url = login_out
        .get("Url")
        .and_then(Value::as_str)
        .ok_or(Error::MissingField("Url"))?;
    let login_url = api.resolve_server_url(login_url)?;

    Ok(SsoStart {
        domain,
        callback_url,
        login_url,
    })
}

/// Exchange the raw IdP callback response for a server token. The platform
/// supplies the opaque string; no URL parsing or guessing is performed here.
pub async fn exchange_callback(api: &ApiClient, response: &str) -> Result<String> {
    api.exchange_sso_response(response).await
}

/// Establish the ASP.NET session from a token. The cookie jar receives
/// `nr2Users` from the response.
pub async fn login_mobile(api: &ApiClient, token: &str) -> Result<()> {
    api.login_mobile(token).await
}

/// Ask the server where the authenticated user should land.
pub async fn redirection(api: &ApiClient, entry: i64, device_id: &str) -> Result<RedirectInfo> {
    let out = api
        .data_action(REDIRECTION, redirection_variables(entry, device_id))
        .await?;
    serde_json::from_value(out).map_err(Error::Json)
}

pub fn redirect(code: i64) -> Redirect {
    Redirect::from_code(code)
}

/// Load the public login screen data (maintenance message, SSO config, flags).
#[allow(clippy::too_many_arguments)]
pub async fn login_screen_data(
    api: &ApiClient,
    device_id: &str,
    device_type: &str,
    is_sso_configured: bool,
    is_biometrics_enabled: bool,
    version_no: &str,
) -> Result<LoginScreenData> {
    let out = api
        .data_action(
            LOGIN_SCREEN_DATA,
            login_variables(
                "",
                device_id,
                is_sso_configured,
                is_biometrics_enabled,
                device_type,
                0,
                version_no,
            ),
        )
        .await?;
    serde_json::from_value(out).map_err(Error::Json)
}

/// Biometric login with the opaque server blob held in the platform key store.
pub async fn bio_login(api: &ApiClient, bio_info_json: &str) -> Result<BioLoginOutcome> {
    let out = api
        .server_action(DO_BIO_LOGIN, bio_login_request(bio_info_json))
        .await?;
    Ok(BioLoginOutcome {
        is_success: out
            .get("IsSuccess")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_extension_required: out
            .get("IsExtensionRequired")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        extension_bio_info_json: out
            .get("ExtensionBioInfoJson")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    })
}

/// Enable or disable biometrics. On success the platform must store
/// `bio_info_json` under `NPGo`/`BioInfo`; an extension blob replaces it on
/// login. This function never touches the key store itself.
pub async fn toggle_biometrics(
    api: &ApiClient,
    device_id: &str,
    enable: bool,
) -> Result<BiometricEnrolment> {
    let out = api
        .server_action(TOGGLE_BIOMETRICS, toggle_request(device_id, enable))
        .await?;
    Ok(BiometricEnrolment {
        date_time: out
            .get("DateTime")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        bio_info_json: out
            .get("BioInfoJson")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })
}

pub async fn logout(api: &ApiClient) -> Result<()> {
    api.logout().await
}

pub async fn unified_logout_url(api: &ApiClient, original_url: &str) -> Result<String> {
    api.unified_logout_url(original_url).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BiometricType;

    #[test]
    fn builds_exact_request_keys() {
        assert_eq!(token_request("resp"), json!({"Response": "resp"}));
        assert_eq!(login_request("tok"), json!({"Token": "tok"}));
        assert_eq!(bio_login_request("blob"), json!({"BioInfoJson": "blob"}));
        assert_eq!(
            toggle_request("d1", true),
            json!({"In_DeviceId": "d1", "IsEnable": true})
        );
        assert_eq!(
            logout_url_request("https://x/"),
            json!({"OriginalUrl": "https://x/"})
        );
    }

    #[test]
    fn builds_exact_screen_variables() {
        let vars = redirection_variables(4, "dev");
        assert_eq!(vars["Entry"], json!(4));
        assert_eq!(vars["DeviceId"], json!("dev"));
        let vars = login_variables("m", "dev", true, false, "android", 2, "1.02");
        assert_eq!(vars["Message"], json!("m"));
        assert_eq!(vars["IsSSOAuthConfigured"], json!(true));
        assert_eq!(vars["RetryNo"], json!(2));
    }

    #[test]
    fn callback_uses_port_scheme_by_default() {
        assert_eq!(
            callback_url(PORT_CALLBACK_SCHEME, "osapps.np.edu.sg"),
            "com.apprewrite.npgo://osapps.np.edu.sg"
        );
        assert_eq!(
            callback_url(ORIGINAL_CALLBACK_SCHEME, "osapps.np.edu.sg"),
            "sg.edu.np.npgo://osapps.np.edu.sg"
        );
    }

    #[test]
    fn biometrics_enum_matches_static_values() {
        assert_eq!(BiometricType::from_id(1), BiometricType::Fingerprint);
    }
}
