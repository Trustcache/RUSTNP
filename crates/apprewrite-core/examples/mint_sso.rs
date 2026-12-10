//! Temporary live diagnostic: mint an OutSystems unified-login URL.
//!
//! Prints only the returned absolute URL on stdout. Diagnostics go to stderr
//! and never include cookies, CSRF tokens, or request headers.

use std::env;
use std::error::Error as StdError;

use apprewrite_core::ApiClient;

#[tokio::main]
async fn main() {
    let mut args = env::args().skip(1);
    let (Some(base), Some(callback)) = (args.next(), args.next()) else {
        eprintln!("usage: mint_sso <base-url> <callback-url>");
        std::process::exit(2);
    };

    let client = match ApiClient::new(&base) {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("kind: {}", classify(&err));
            std::process::exit(1);
        }
    };

    match client.unified_login_url(&callback).await {
        Ok(url) => println!("{url}"),
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("kind: {}", classify(&err));
            std::process::exit(1);
        }
    }
}

fn classify(err: &apprewrite_core::Error) -> &'static str {
    match err {
        apprewrite_core::Error::Server { .. } => "ServerException",
        apprewrite_core::Error::HttpStatus(..) => "HTTP status",
        apprewrite_core::Error::Http(inner) => {
            if inner.is_connect() {
                let mut chain = String::new();
                let mut source: Option<&(dyn StdError + 'static)> = inner.source();
                while let Some(cause) = source {
                    chain.push_str(&cause.to_string().to_lowercase());
                    chain.push(' ');
                    source = cause.source();
                }
                if chain.contains("dns")
                    || chain.contains("name resolution")
                    || chain.contains("lookup")
                    || chain.contains("name or service")
                {
                    "DNS"
                } else if chain.contains("rustls")
                    || chain.contains("tls")
                    || chain.contains("certificate")
                {
                    "TLS"
                } else {
                    "connect"
                }
            } else if inner.is_timeout() {
                "timeout"
            } else {
                "request"
            }
        }
        _ => "other",
    }
}
