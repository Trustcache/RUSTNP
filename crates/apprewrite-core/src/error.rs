use std::time::Duration;

use serde_json::Value;

pub type Result<T> = std::result::Result<T, Error>;

/// Message used when a data endpoint answers with an HTML page. With redirects
/// followed, that is the sign-in page served to a signed-out session.
pub const WEB_PAGE_RESPONSE: &str = "the server returned a web page instead of data";

/// True when a successful response body is an HTML page rather than JSON.
pub fn is_web_page(content_type: &str, body: &str) -> bool {
    content_type.to_ascii_lowercase().contains("text/html") || body.trim_start().starts_with('<')
}

/// Bounded wall-clock budget for a single screen-service call. Mirrors the
/// runtime's per-action timeout; `applicationDefaultTimeout` is 0 in the
/// shipped manifest, so without this a suspended/slow call can leave the UI
/// waiting forever.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Errors surfaced to the UI. Every server-side failure keeps the raw payload so
/// the diagnostics screen can show what the server actually returned.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    /// A call exceeded its bounded wall-clock budget. Distinct from a generic
    /// `Http` error so the UI can show a precise, actionable timeout message.
    #[error("request {action} timed out after {millis} ms")]
    RequestTimeout { action: String, millis: u64 },

    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("invalid URL: {0}")]
    Url(#[from] url::ParseError),

    #[error("server exception {}: {}", .code.as_deref().unwrap_or("unknown"), .message)]
    Server {
        code: Option<String>,
        message: String,
        raw: Value,
    },

    #[error(
        "the app version changed; a new action catalogue is required (module={module_changed}, api={api_changed})"
    )]
    ViewChanged {
        module_changed: bool,
        api_changed: bool,
    },

    #[error("request suspended; poll request token {0}")]
    Suspended(String),

    #[error("suspended request {token} still pending after {attempts} poll attempts")]
    SuspendedPollExhausted { token: String, attempts: u32 },

    #[error("unexpected HTTP status {0}: {1}")]
    HttpStatus(u16, String),

    #[error("not logged in")]
    NotLoggedIn,

    /// User-facing MC rejection; not suitable for shared diagnostic logs.
    #[error("{message}")]
    McRejected {
        message: String,
        is_file_error: bool,
    },

    /// The static RE evidence does not determine this response field/shape.
    /// Never guess data for an unverified contract; surface this to diagnostics.
    #[error("unverified server contract: {0}")]
    Unverified(String),

    #[error("action not found: {0}")]
    UnknownAction(String),

    #[error("missing field `{0}` in server response")]
    MissingField(&'static str),

    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn from_outystems_exception(raw: Value) -> Self {
        let message = extract_message(&raw).unwrap_or_else(|| raw.to_string());
        let code = extract_code(&raw);
        Error::Server { code, message, raw }
    }
}

fn extract_message(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => {
            for key in [
                "message",
                "Message",
                "errorMessage",
                "ErrorMessage",
                "description",
                "Description",
            ] {
                if let Some(s) = map.get(key).and_then(Value::as_str) {
                    return Some(s.to_owned());
                }
            }
            // OutSystems usually nests as exception.message.message.
            for key in ["message", "Message", "error", "Error"] {
                if let Some(inner) = map.get(key) {
                    if let Some(s) = extract_message(inner) {
                        return Some(s);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_code(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            for key in ["code", "Code", "errorCode", "ErrorCode", "exceptionType"] {
                if let Some(s) = map.get(key) {
                    return Some(match s {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    });
                }
            }
            for key in ["message", "Message", "error", "Error"] {
                if let Some(inner) = map.get(key) {
                    if let Some(c) = extract_code(inner) {
                        return Some(c);
                    }
                }
            }
            None
        }
        _ => None,
    }
}
