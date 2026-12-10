//! Temporary live diagnostic: establish a session with a captured SSO token.
//!
//! Prints a minimal, non-secret summary on success. Never prints cookie values,
//! CSRF tokens, or request headers.

use std::env;

use apprewrite_core::ApiClient;

#[tokio::main]
async fn main() {
    let mut args = env::args().skip(1);
    let (Some(base), Some(token)) = (args.next(), args.next()) else {
        eprintln!("usage: login_token <base-url> <token>");
        std::process::exit(2);
    };

    let client = match ApiClient::new(&base) {
        Ok(client) => client,
        Err(err) => {
            eprintln!("CLIENT ERROR: {err}");
            std::process::exit(1);
        }
    };

    if let Err(err) = client.login_mobile(&token).await {
        eprintln!("LOGIN FAILED: {err}");
        std::process::exit(1);
    }

    match client.user_info().await {
        Ok(info) => {
            println!("LOGIN OK");
            println!("user_name: {}", info.user_name);
            println!("saml_auth_configured: {}", info.is_saml_auth_configured);
            match client.roles().await {
                Ok(roles) => println!(
                    "roles: {}",
                    roles
                        .iter()
                        .map(|r| r.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Err(_) => println!("roles: unavailable"),
            }
            let cookies = client
                .cookie_header_for(client.base_url())
                .unwrap_or_default();
            let names = cookies
                .split(';')
                .filter_map(|pair| pair.split_once('=').map(|(name, _)| name.trim()))
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>();
            println!("cookie_names: {}", names.join(", "));
        }
        Err(err) => {
            eprintln!("LOGIN OK but user_info failed: {err}");
            std::process::exit(1);
        }
    }
}
