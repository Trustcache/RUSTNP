//! Opt-in live check for a saved, authenticated browser cookie header.
//!
//! Run with `NPGO_LIVE_COOKIE_FILE=/path/to/header cargo run -p apprewrite-core
//! --example live_session_check`. The file is read locally and never printed;
//! the check reports only whether the roles and Home schedule calls succeeded.
//! Without the environment variable this exits without any network access.

use apprewrite_core::{ApiClient, PRODUCTION_BASE};

#[tokio::main]
async fn main() {
    let path = match std::env::var("NPGO_LIVE_COOKIE_FILE") {
        Ok(path) if !path.trim().is_empty() => path,
        _ => {
            println!("NPGO_LIVE_COOKIE_FILE not set; no requests made");
            return;
        }
    };
    let cookie = match std::fs::read_to_string(path) {
        Ok(value) => value.trim().to_owned(),
        Err(_) => {
            println!("cookie file unreadable; no requests made");
            return;
        }
    };
    // Use the minimal authenticated header the development import path would
    // paste: only the four platform cookies. Values stay in this process and
    // are never printed, logged or written back to disk.
    const KEEP: &[&str] = &["nr1Users", "nr2Users", "ASP.NET_SessionId", "Users.sid"];
    let minimal = cookie
        .split(';')
        .filter_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            KEEP.iter()
                .any(|keep| keep.eq_ignore_ascii_case(name.trim()))
                .then(|| format!("{}={}", name.trim(), value.trim()))
        })
        .collect::<Vec<_>>()
        .join("; ");
    // `with_session` binds the decoded CSRF token from the raw nr2Users value;
    // the raw header is kept for transport.
    let client = match ApiClient::with_session(PRODUCTION_BASE, minimal, None) {
        Ok(client) => client,
        Err(_) => {
            println!("client construction failed");
            return;
        }
    };

    let roles = client.fetch_roles().await;
    println!("roles_ok={}", roles.is_ok());
    let schedule = client.user_schedule().await;
    match schedule {
        Ok(classes) => println!("schedule_ok=true classes={}", classes.len()),
        Err(_) => println!("schedule_ok=false classes=0"),
    }
}
