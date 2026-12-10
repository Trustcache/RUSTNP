//! Server-brokered SSO contract, owned by `apprewrite-core`.
//!
//! Evidence: the shipped `SingleSignOnMobile.controller.js` (paths catalogued in
//! `api-catalogue.json`). The client never performs OAuth/OIDC:
//! the server issues the authorize URL, receives the IdP callback, exchanges
//! the callback's raw query for a token, and establishes its own session. No
//! client id, PKCE, token parsing or IdP request is implemented here.
//!
//! The action paths below are aliases/re-exports of the catalogue constants in
//! [`crate::auth`]; there is deliberately one literal per path in this crate.

use serde_json::Value;
use url::Url;

use crate::api::ApiClient;
pub use crate::api::LOGIN_VIEW;
pub use crate::auth::{
    DO_LOGIN_MOBILE, GET_REQUEST_DOMAIN, GET_TOKEN, UNIFIED_LOGIN_URL, UNIFIED_LOGOUT_URL,
};
use crate::auth::{
    domain_request, login_request, login_url_request, logout_url_request, token_request,
};
use crate::error::{Error, Result};
use crate::model::UserInfo;

/// The two URLs the platform layer needs to drive the external auth session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoFlow {
    pub callback_url: String,
    pub authorize_url: String,
}

/// Screen-relative path of the public login screen. The official XHR that
/// mints the SSO authorize URL ran on this screen, so it is the Referer for the
/// login-flow server actions.
pub const LOGIN_SCREEN_PATH: &str = "NPGoLogin";
/// Path-bearing callback used by the official app's successful SSO return leg:
/// `sg.edu.np.npgo://osapps.np.edu.sg/NPGo/NPGoLogin`.
pub const LOGIN_CALLBACK_PATH: &str = "NPGo/NPGoLogin";

/// Build `{package}://{domain}`. Empty input after trimming is rejected by
/// returning an empty string so callers must fail closed; no other rewriting is
/// done (the package id and server-provided domain are passed through as-is).
pub fn sso_callback_url(package: &str, domain: &str) -> String {
    let package = package.trim();
    let domain = domain.trim();
    if package.is_empty() || domain.is_empty() {
        return String::new();
    }
    format!("{package}://{domain}")
}

/// Build `{package}://{domain}/{path}` for a callback that returns to a
/// specific app path, e.g. `sso_callback_url_at(pkg, domain, "NPGo/NPGoLogin")`.
/// Surrounding slashes on `path` are trimmed so the result has exactly one
/// separator. Empty package, domain or path fails closed with an empty string,
/// matching [`sso_callback_url`].
pub fn sso_callback_url_at(package: &str, domain: &str, path: &str) -> String {
    let package = package.trim();
    let domain = domain.trim();
    let path = path.trim().trim_matches('/');
    if package.is_empty() || domain.is_empty() || path.is_empty() {
        return String::new();
    }
    format!("{package}://{domain}/{path}")
}

/// Extract the raw callback query from a full SSO URI or a bare query string.
///
/// The result is the exact substring between `?` and `#` (or the fragment when
/// the query is empty and the fragment looks like a query): no decoding,
/// re-encoding, sorting, or duplicate-key removal. The `url` crate validates
/// the URI's scheme and authority; the query itself is sliced from the caller's
/// input so its original octets are preserved.
pub fn sso_callback_query(uri_or_query: &str) -> Result<String> {
    callback_query(uri_or_query, false)
}

/// WebView hand-off variant: a structurally valid `scheme://authority` callback
/// with no query is an empty query, because the authenticated WebView cookie
/// header carries the session instead. Empty/bare/malformed input is still
/// rejected, so the manual paste path keeps the strict [`sso_callback_query`].
pub fn sso_callback_query_or_empty(uri_or_query: &str) -> Result<String> {
    callback_query(uri_or_query, true)
}

fn callback_query(uri_or_query: &str, allow_empty: bool) -> Result<String> {
    if uri_or_query.is_empty() {
        return Err(Error::Other(
            "sso_callback_query requires a callback URI or raw query".into(),
        ));
    }
    if uri_or_query
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Error::Other(
            "sso_callback_query rejects whitespace and control characters".into(),
        ));
    }

    let (query, fragment) = if uri_or_query.contains("://") {
        let parsed = Url::parse(uri_or_query).map_err(|error| {
            Error::Other(format!("sso_callback_query: invalid callback URI: {error}"))
        })?;
        if parsed.cannot_be_a_base() || parsed.host_str().is_none_or(str::is_empty) {
            return Err(Error::Other(
                "sso_callback_query: callback URI must have scheme://authority".into(),
            ));
        }
        split_query_and_fragment(uri_or_query)
    } else {
        if has_scheme_prefix_without_authority(uri_or_query) {
            return Err(Error::Other(
                "sso_callback_query: callback URI must have scheme://authority".into(),
            ));
        }
        let bare = uri_or_query.strip_prefix('?').unwrap_or(uri_or_query);
        if bare.starts_with('?') {
            return Err(Error::Other(
                "sso_callback_query: malformed bare callback query".into(),
            ));
        }
        if bare
            .split_once('?')
            .is_some_and(|(before, _)| before.contains('/'))
            || first_key(split_bare_query_and_fragment(bare).0).contains('/')
        {
            return Err(Error::Other(
                "sso_callback_query: bare callback value looks like a path, not a query".into(),
            ));
        }
        split_bare_query_and_fragment(bare)
    };

    if !query.is_empty() {
        return looks_like_query(query)
            .then(|| query.to_owned())
            .ok_or_else(|| Error::Other("sso_callback_query: malformed callback query".into()));
    }
    match fragment.filter(|value| looks_like_query(value)) {
        Some(fragment) => Ok(fragment.to_owned()),
        None if allow_empty && uri_or_query.contains("://") => Ok(String::new()),
        None => Err(Error::Other(
            "sso_callback_query: callback has no query string".into(),
        )),
    }
}

/// Redacted callback shape for diagnostics: `scheme://host` plus query **key
/// names only**. Values are never copied into the log (or into any error).
pub fn sso_callback_shape(uri_or_query: &str) -> String {
    let (origin, query) = if uri_or_query.contains("://") {
        match Url::parse(uri_or_query) {
            Ok(parsed) => (
                format!(
                    "{}://{}",
                    parsed.scheme(),
                    parsed.host_str().unwrap_or("(no host)")
                ),
                parsed.query().map(ToOwned::to_owned),
            ),
            Err(_) => (
                "(unparseable callback URI)".to_owned(),
                Some(split_query_and_fragment(uri_or_query).0.to_owned()),
            ),
        }
    } else {
        (
            "(bare query, no scheme/host)".to_owned(),
            Some(split_bare_query_and_fragment(uri_or_query).0.to_owned()),
        )
    };
    let keys: Vec<&str> = query
        .as_deref()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('=').map_or(pair, |(key, _)| key))
        .collect();
    if keys.is_empty() {
        format!("{origin} keys=[]")
    } else {
        format!("{origin} keys=[{}]", keys.join(","))
    }
}

/// A bare query has no `?` marker once an optional leading one is stripped.
fn split_bare_query_and_fragment(value: &str) -> (&str, Option<&str>) {
    match value.split_once('#') {
        Some((query, fragment)) => (query, Some(fragment)),
        None => (value, None),
    }
}

fn split_query_and_fragment(value: &str) -> (&str, Option<&str>) {
    let (before_fragment, fragment) = match value.split_once('#') {
        Some((before, after)) => (before, Some(after)),
        None => (value, None),
    };
    let query = before_fragment
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default();
    (query, fragment)
}

fn looks_like_query(value: &str) -> bool {
    value
        .split('&')
        .any(|pair| pair.split_once('=').is_some_and(|(key, _)| !key.is_empty()))
}

fn first_key(query: &str) -> &str {
    query.split_once('=').map(|(key, _)| key).unwrap_or(query)
}

/// Reject opaque URIs such as `mailto:code=1`: the native callback is always
/// `scheme://authority?query`. Colons inside a bare query's values are fine.
fn has_scheme_prefix_without_authority(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let prefix = &value[..colon];
    if prefix.is_empty() || prefix.contains(['=', '/', '?', '#']) {
        return false;
    }
    let mut chars = prefix.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Read a non-empty server output field, failing closed on missing, wrong-typed
/// or empty values rather than substituting an empty default.
fn required_output(data: &Value, field: &'static str, label: &str) -> Result<String> {
    let value = data.get(field).and_then(Value::as_str).ok_or_else(|| {
        Error::Unverified(format!(
            "{label}: missing or non-text `{field}` in server response"
        ))
    })?;
    if value.trim().is_empty() {
        return Err(Error::Unverified(format!(
            "{label}: empty `{field}` in server response"
        )));
    }
    Ok(value.to_owned())
}

impl ApiClient {
    /// Resolve a server-returned URL against this client's base. The live
    /// service returns relative login URLs such as
    /// `/Users/SAMLLogin.aspx?OriginalURL=...`; these are not usable by the
    /// platform's external-browser bridge until made absolute. Absolute URLs
    /// pass through unchanged, including their query octets, so an already
    /// resolved Microsoft/Entra URL is never rewritten.
    pub fn resolve_server_url(&self, value: &str) -> Result<String> {
        if Url::parse(value).is_ok() {
            return Ok(value.to_owned());
        }
        Ok(self.base_url().join(value)?.to_string())
    }

    /// `ActionGetRequestDomain` → `Domain`.
    ///
    /// The catalogue entry declares `viewName: "*"`, which the server rejects
    /// with "No role validation found". The public login view is verified live.
    pub async fn request_domain(&self) -> Result<String> {
        let data = self
            .server_action_in_view(LOGIN_VIEW, GET_REQUEST_DOMAIN, domain_request())
            .await?;
        required_output(&data, "Domain", "request_domain")
    }

    /// `ActionUser_GetUnifiedLoginUrl(OriginalUrl, ToolName)` → absolute `Url`.
    /// The shipped native flow always sends an empty `ToolName`.
    pub async fn unified_login_url(&self, original_url: &str) -> Result<String> {
        let data = self
            .server_action_in_view(
                LOGIN_VIEW,
                UNIFIED_LOGIN_URL,
                login_url_request(original_url, ""),
            )
            .await?;
        self.resolve_server_url(&required_output(&data, "Url", "unified_login_url")?)
    }

    /// Request the server domain, build the path-bearing app callback, and ask
    /// the server for the IdP authorize URL. The returned `authorize_url` is
    /// always absolute (relative server URLs resolve against this client's
    /// base). One client must span begin → finish so the cookie jar carries the
    /// session established by `finish_sso`.
    ///
    /// The official app returned to `.../NPGo/NPGoLogin` (a root callback
    /// carried no query through the WebView hand-off), and its URL-minting XHR
    /// sent the login screen as Referer. Both are set here before the
    /// login-flow server actions run. `&mut self` is required because the
    /// client records the Referer for the remainder of this flow.
    pub async fn begin_sso(&mut self, package: &str) -> Result<SsoFlow> {
        self.set_screen_referer(LOGIN_SCREEN_PATH);
        let domain = self.request_domain().await?;
        let callback_url = sso_callback_url_at(package, &domain, LOGIN_CALLBACK_PATH);
        if callback_url.is_empty() {
            return Err(Error::Unverified(
                "begin_sso: package id or server Domain was empty".into(),
            ));
        }
        let authorize_url = self.unified_login_url(&callback_url).await?;
        Ok(SsoFlow {
            callback_url,
            authorize_url,
        })
    }

    /// `ActionGetToken(Response=<raw callback query>)` → `Token`.
    /// `ActionGetToken` declares `viewName: "*"`; the live-verified public
    /// login view is required or the server raises "No role validation found".
    /// An empty `Response` is only allowed when the caller has supplied the
    /// authenticated WebView cookie header via [`ApiClient::set_cookie_header`].
    pub async fn exchange_sso_response(&self, response: &str) -> Result<String> {
        if response.trim().is_empty() && !self.has_caller_cookie() {
            return Err(Error::Other(
                "exchange_sso_response requires a non-empty raw callback query or a caller-supplied cookie header".into(),
            ));
        }
        let data = self
            .server_action_in_view(LOGIN_VIEW, GET_TOKEN, token_request(response))
            .await?;
        required_output(&data, "Token", "exchange_sso_response")
    }

    /// `ActionDoLoginMobile(Token)`. Establishes the server session in this
    /// client's cookie jar; deliberately does not call `user_info()`.
    pub async fn login_mobile(&self, token: &str) -> Result<()> {
        if token.trim().is_empty() {
            return Err(Error::Other(
                "login_mobile requires a non-empty token".into(),
            ));
        }
        self.server_action(DO_LOGIN_MOBILE, login_request(token))
            .await?;
        Ok(())
    }

    /// Complete the native callback leg on one `ApiClient`: extract the raw
    /// query, exchange it, establish the session, then read the user.
    pub async fn finish_sso(&self, callback_uri: &str) -> Result<UserInfo> {
        let raw_query = sso_callback_query(callback_uri)?;
        self.finish_sso_response(&raw_query).await
    }

    /// Return leg when the WebView callback carried no query: install its
    /// authenticated cookies and call `ActionGetToken` with an empty `Response`
    /// before establishing the server session on this same client.
    pub async fn finish_sso_with_cookie_header(&mut self, cookie_header: &str) -> Result<UserInfo> {
        if cookie_header.trim().is_empty() {
            return Err(Error::Other(
                "finish_sso_with_cookie_header requires a non-empty cookie header".into(),
            ));
        }
        self.set_cookie_header(cookie_header.to_owned());
        self.finish_sso_response("").await
    }

    /// Shared exchange → login → user tail for both callback shapes.
    async fn finish_sso_response(&self, raw_query: &str) -> Result<UserInfo> {
        let token = self.exchange_sso_response(raw_query).await?;
        self.login_mobile(&token).await?;
        self.user_info().await
    }

    /// `ActionUser_GetUnifiedLogoutUrl(OriginalUrl)` → absolute `Url`.
    /// This action also declares `viewName: "*"`; the logout mirror uses the
    /// same verified public login view as `logout()`.
    pub async fn unified_logout_url(&self, original_url: &str) -> Result<String> {
        let data = self
            .server_action_in_view(
                LOGIN_VIEW,
                UNIFIED_LOGOUT_URL,
                logout_url_request(original_url),
            )
            .await?;
        self.resolve_server_url(&required_output(&data, "Url", "unified_logout_url")?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_url_is_package_scheme_plus_domain() {
        assert_eq!(
            sso_callback_url("com.apprewrite.npgo", "osapps.np.edu.sg"),
            "com.apprewrite.npgo://osapps.np.edu.sg"
        );
        assert_eq!(
            sso_callback_url(" pkg ", " osapps.np.edu.sg "),
            "pkg://osapps.np.edu.sg"
        );
    }

    #[test]
    fn callback_url_rejects_empty_inputs() {
        assert_eq!(sso_callback_url("", "osapps.np.edu.sg"), "");
        assert_eq!(sso_callback_url("pkg", ""), "");
        assert_eq!(sso_callback_url("  ", "  "), "");
    }

    #[test]
    fn callback_url_at_is_exact_and_trims_surrounding_slashes() {
        assert_eq!(
            sso_callback_url_at("sg.edu.np.npgo", "osapps.np.edu.sg", "NPGo/NPGoLogin"),
            "sg.edu.np.npgo://osapps.np.edu.sg/NPGo/NPGoLogin"
        );
        assert_eq!(
            sso_callback_url_at(" pkg ", " osapps.np.edu.sg ", "/NPGo/NPGoLogin/"),
            "pkg://osapps.np.edu.sg/NPGo/NPGoLogin"
        );
        // The path-bearing form is what `begin_sso` uses; `LOGIN_CALLBACK_PATH`
        // is the exact official path segment.
        assert_eq!(LOGIN_CALLBACK_PATH, "NPGo/NPGoLogin");
    }

    #[test]
    fn callback_url_at_rejects_empty_inputs() {
        assert_eq!(sso_callback_url_at("", "domain", "NPGo/NPGoLogin"), "");
        assert_eq!(sso_callback_url_at("pkg", "", "NPGo/NPGoLogin"), "");
        assert_eq!(sso_callback_url_at("pkg", "domain", "  "), "");
        assert_eq!(sso_callback_url_at("pkg", "domain", "/"), "");
    }

    #[test]
    fn query_is_verbatim_from_full_uri() {
        let callback = "com.apprewrite.npgo://osapps.np.edu.sg?code=a%20b&state=s%2B1&code=dup";
        assert_eq!(
            sso_callback_query(callback).unwrap(),
            "code=a%20b&state=s%2B1&code=dup"
        );
        assert_eq!(
            sso_callback_query("https://login.example/cb?code=x&state=y#ignored").unwrap(),
            "code=x&state=y"
        );
    }

    #[test]
    fn query_is_verbatim_from_bare_query() {
        assert_eq!(
            sso_callback_query("code=a+b%2Bc&state=x&code=dup").unwrap(),
            "code=a+b%2Bc&state=x&code=dup"
        );
        assert_eq!(sso_callback_query("?code=abc").unwrap(), "code=abc");
    }

    #[test]
    fn malformed_callbacks_are_rejected() {
        for input in [
            "",
            "garbage",
            "code=a b",
            "code=a\nb",
            "://host?code=1",
            "scheme://?code=1",
            "mailto:code=1",
            "scheme:opaque?code=1",
            "scheme://host",
            "scheme://host?",
            "scheme://host?not-a-query",
            "=value",
            "/path?code=1",
        ] {
            assert!(
                sso_callback_query(input).is_err(),
                "expected rejection of {input:?}"
            );
        }
    }

    #[test]
    fn fragment_fallback_only_when_it_looks_like_a_query() {
        assert_eq!(
            sso_callback_query("com.apprewrite.npgo://osapps.np.edu.sg#code=a%20b&state=x")
                .unwrap(),
            "code=a%20b&state=x"
        );
        assert_eq!(sso_callback_query("#code=abc").unwrap(), "code=abc");
        assert!(sso_callback_query("scheme://host#fragment").is_err());
        assert!(sso_callback_query("scheme://host?code=1#fragment").is_ok());
    }

    #[test]
    fn webview_callback_without_query_yields_empty_query() {
        assert_eq!(
            sso_callback_query_or_empty("com.apprewrite.npgo://osapps.np.edu.sg").unwrap(),
            ""
        );
        assert_eq!(sso_callback_query_or_empty("code=abc").unwrap(), "code=abc");
        // Strict path and empty input still reject.
        assert!(sso_callback_query("com.apprewrite.npgo://osapps.np.edu.sg").is_err());
        assert!(sso_callback_query_or_empty("").is_err());
        assert!(sso_callback_query_or_empty("garbage").is_err());
    }

    #[test]
    fn diagnostic_shape_never_includes_query_values() {
        let shape = sso_callback_shape(
            "com.apprewrite.npgo://osapps.np.edu.sg?code=SUPERSECRET&state=another-secret",
        );
        assert!(
            shape.contains("com.apprewrite.npgo://osapps.np.edu.sg"),
            "{shape}"
        );
        assert!(shape.contains("code") && shape.contains("state"), "{shape}");
        assert!(!shape.contains("SUPERSECRET"), "{shape}");
        assert!(!shape.contains("another-secret"), "{shape}");
        assert!(sso_callback_shape("code=abc&x=1").contains("keys=[code,x]"));
    }

    #[test]
    fn error_messages_do_not_echo_the_callback() {
        let error = sso_callback_query("code=secret%20value with space")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("secret"));
    }

    #[test]
    fn relative_server_urls_resolve_against_base_with_query_verbatim() {
        let api = ApiClient::new(crate::api::PRODUCTION_BASE).unwrap();
        let query = "OriginalURL=com.apprewrite.npgo%3A%2F%2Fosapps.np.edu.sg&STATE=a+b&STATE=%2Fz";
        assert_eq!(
            api.resolve_server_url(&format!("/Users/SAMLLogin.aspx?{query}"))
                .unwrap(),
            format!("https://osapps.np.edu.sg/Users/SAMLLogin.aspx?{query}")
        );
        // A relative path without a leading slash resolves under /NPGo/.
        assert_eq!(
            api.resolve_server_url("Users/SAMLLogin.aspx?a=1").unwrap(),
            "https://osapps.np.edu.sg/NPGo/Users/SAMLLogin.aspx?a=1"
        );
    }

    #[test]
    fn absolute_server_urls_pass_through_unchanged() {
        let api = ApiClient::new(crate::api::PRODUCTION_BASE).unwrap();
        let absolute = "https://login.microsoftonline.com/cba9e115-3016-4462-a1ab-a565cba0cdf1/saml2?SAMLRequest=a%2Bb&c=%2F";
        assert_eq!(api.resolve_server_url(absolute).unwrap(), absolute);
    }
}
