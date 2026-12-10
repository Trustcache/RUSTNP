//! Verify that the committed generated files still match the static catalogue.
//! This build script never writes into src/ and never contacts a server.

use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let workspace = manifest.parent().unwrap().parent().unwrap();
    let catalogue = workspace.join("api-catalogue.json");
    println!("cargo:rerun-if-changed={}", catalogue.display());
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("src/catalogue.rs").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("src/schema.rs").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("tools/generate.py").display()
    );

    let raw = fs::read_to_string(&catalogue).expect("App-Rewrite/api-catalogue.json is required");
    let data: serde_json::Value = serde_json::from_str(&raw).expect("invalid api-catalogue.json");
    let actions = data["actions"].as_array().expect("actions array");
    let tables = data["localTables"].as_array().expect("localTables array");
    assert_eq!(actions.len(), 94, "unexpected action count in catalogue");
    assert_eq!(tables.len(), 13, "unexpected table count in catalogue");

    let catalogue_rs =
        fs::read_to_string(manifest.join("src/catalogue.rs")).expect("committed catalogue.rs");
    let schema_rs =
        fs::read_to_string(manifest.join("src/schema.rs")).expect("committed schema.rs");

    let expected_actions = format!("EXPECTED_ACTION_COUNT: usize = {};", actions.len());
    let expected_tables = format!("EXPECTED_TABLE_COUNT: usize = {};", tables.len());
    assert!(
        catalogue_rs.contains(&expected_actions),
        "regenerate catalogue.rs"
    );
    assert!(
        catalogue_rs.contains(&expected_tables),
        "regenerate catalogue.rs"
    );
    assert!(schema_rs.contains(&expected_tables), "regenerate schema.rs");

    for (key, needle) in [
        ("moduleVersionToken", "MODULE_VERSION_TOKEN"),
        ("baseUrl", "BASE_PATH"),
    ] {
        let value = data[key].as_str().expect(key);
        let value = if key == "baseUrl" {
            value
                .rsplit_once("/NPGo")
                .map(|(_, rest)| format!("/NPGo{rest}"))
                .unwrap_or_default()
        } else {
            value.to_owned()
        };
        assert!(
            catalogue_rs.contains(&format!("{needle}: &str = \"{value}\"")),
            "regenerate catalogue.rs ({key} drift)"
        );
    }
    let anonymous = data["auth"]["csrf"]["anonymousToken"]
        .as_str()
        .expect("anonymous token");
    assert!(
        catalogue_rs.contains(&format!("ANONYMOUS_CSRF: &str = \"{anonymous}\"")),
        "regenerate catalogue.rs (CSRF drift)"
    );

    let mut paths = std::collections::BTreeSet::new();
    for action in actions {
        let path = action["path"].as_str().expect("action path");
        assert!(paths.insert(path), "duplicate action path: {path}");
        let token = action["apiVersion"].as_str().expect("apiVersion");
        assert!(
            catalogue_rs.contains(&format!("path: \"{path}\""))
                && catalogue_rs.contains(&format!("api_version: \"{token}\"")),
            "regenerate catalogue.rs (missing {path})"
        );
    }
    for table in tables {
        let name = table["table"].as_str().expect("table name");
        assert!(
            schema_rs.contains(name),
            "regenerate schema.rs (missing {name})"
        );
    }

    println!("cargo:rustc-env=NPGO_ACTION_COUNT={}", actions.len());
    println!("cargo:rustc-env=NPGO_TABLE_COUNT={}", tables.len());
}
