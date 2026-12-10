//! App Rewrite core.
//!
//! Reconstructed from static analysis of `NPGo!-1.02.apkm`; see
//! `../work/reports/RE-DOSSIER.md` and the checked-in `api-catalogue.json`.
//! Live verification is documented on individual API contracts.

pub mod api;
pub mod auth;
pub mod catalogue;
pub mod error;
pub mod mc;
pub mod model;
pub mod protocol;
pub mod schema;
pub mod sso;
pub mod store;
pub mod sync;

pub use api::{ApiClient, LOGIN_VIEW, PRODUCTION_BASE, session_probe, validate_session};
pub use auth::{
    DO_BIO_LOGIN, DO_LOGOUT, DO_LOGOUT_MOBILE, GET_UNIFIED_LOGIN_URL, LOGIN_SCREEN_DATA,
    REDIRECTION, TOGGLE_BIOMETRICS,
};
pub use error::{Error, Result, WEB_PAGE_RESPONSE};
pub use sso::{
    DO_LOGIN_MOBILE, GET_REQUEST_DOMAIN, GET_TOKEN, LOGIN_CALLBACK_PATH, LOGIN_SCREEN_PATH,
    SsoFlow, UNIFIED_LOGIN_URL, UNIFIED_LOGOUT_URL, sso_callback_query,
    sso_callback_query_or_empty, sso_callback_shape, sso_callback_url, sso_callback_url_at,
};
pub use store::Store;
pub use sync::{SyncEngine, SyncUnit};
