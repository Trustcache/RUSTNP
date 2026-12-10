//! Machine-readable catalogue assertions against the committed generated files.
//! No network access; the JSON is a static RE artefact.

use std::collections::BTreeSet;

use apprewrite_core::api;
use apprewrite_core::catalogue;
use apprewrite_core::schema;
use apprewrite_core::sso;
use serde_json::Value;

const CATALOGUE_JSON: &str = include_str!("../../../api-catalogue.json");

#[test]
fn counts_match_the_static_catalogue() {
    let data: Value = serde_json::from_str(CATALOGUE_JSON).unwrap();
    assert_eq!(data["actions"].as_array().unwrap().len(), 94);
    assert_eq!(data["localTables"].as_array().unwrap().len(), 13);
    assert_eq!(catalogue::EXPECTED_ACTION_COUNT, 94);
    assert_eq!(catalogue::ACTION_COUNT, 94);
    assert_eq!(catalogue::ACTIONS.len(), 94);
    assert_eq!(schema::EXPECTED_TABLE_COUNT, 13);
    assert_eq!(schema::TABLE_COUNT, 13);
    assert_eq!(schema::SCHEMA.len(), 13);
}

#[test]
fn every_action_has_a_unique_path_and_a_token() {
    let mut paths = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut servers = 0;
    let mut data_actions = 0;
    for action in catalogue::ACTIONS {
        assert!(paths.insert(action.path), "duplicate path {}", action.path);
        assert!(ids.insert(action.id), "duplicate id {}", action.id);
        assert!(!action.api_version.is_empty(), "{}", action.path);
        assert!(!action.view_name.is_empty(), "{}", action.path);
        match action.kind {
            catalogue::ActionKind::ServerAction => servers += 1,
            catalogue::ActionKind::DataAction => data_actions += 1,
        }
    }
    assert_eq!(servers, 52);
    assert_eq!(data_actions, 42);
}

#[test]
fn app_requested_action_constants_exist_in_catalogue() {
    for path in [
        api::GET_USER_SCHEDULE,
        api::GET_IPL_CLASSES,
        api::GET_OAL_CLASSES,
        api::SYNC_STUDENT_TESTS,
        api::SYNC_MODULE_LIST_PL,
        api::GET_CARD_INFO,
        api::TOGGLE_BIOMETRICS,
        api::HOME_UNREAD_REMINDER,
        api::ACKNOWLEDGE_NOTIFICATION,
        api::ATTENDANCE_INFO,
        api::CLASS_DETAILS,
        api::MODULE_ATTENDANCE_LIST,
    ] {
        assert!(
            catalogue::find(path).is_some(),
            "unknown action path {path}"
        );
    }
}

#[test]
fn sso_action_constants_exist_at_exact_paths() {
    for (name, path, expected) in [
        (
            "GET_REQUEST_DOMAIN",
            sso::GET_REQUEST_DOMAIN,
            "screenservices/SingleSignOnMobile/ActionGetRequestDomain",
        ),
        (
            "UNIFIED_LOGIN_URL",
            sso::UNIFIED_LOGIN_URL,
            "screenservices/NPGo/MainFlow/NPGoLogin/ActionUser_GetUnifiedLoginUrl",
        ),
        (
            "GET_TOKEN",
            sso::GET_TOKEN,
            "screenservices/SingleSignOnMobile/ActionGetToken",
        ),
        (
            "DO_LOGIN_MOBILE",
            sso::DO_LOGIN_MOBILE,
            "screenservices/NPGo/MainFlow/NPGoLogin/ActionDoLoginMobile",
        ),
        (
            "UNIFIED_LOGOUT_URL",
            sso::UNIFIED_LOGOUT_URL,
            "screenservices/NPGo/ActionUser_GetUnifiedLogoutUrl",
        ),
        (
            "DO_LOGOUT",
            api::DO_LOGOUT,
            "screenservices/NPGo/ActionDoLogout",
        ),
        (
            "DO_LOGOUT_MOBILE",
            api::DO_LOGOUT_MOBILE,
            "screenservices/NPGo/ActionDoLogoutMobile",
        ),
    ] {
        assert_eq!(path, expected, "{name} has the wrong path");
        assert!(
            catalogue::find(path).is_some(),
            "unknown action {name}: {path}"
        );
    }
    assert_eq!(apprewrite_core::GET_REQUEST_DOMAIN, sso::GET_REQUEST_DOMAIN);
    assert_eq!(apprewrite_core::UNIFIED_LOGIN_URL, sso::UNIFIED_LOGIN_URL);
    assert_eq!(apprewrite_core::GET_TOKEN, sso::GET_TOKEN);
    assert_eq!(apprewrite_core::DO_LOGIN_MOBILE, sso::DO_LOGIN_MOBILE);
    assert_eq!(apprewrite_core::UNIFIED_LOGOUT_URL, sso::UNIFIED_LOGOUT_URL);
    assert_eq!(apprewrite_core::DO_LOGOUT, api::DO_LOGOUT);
    assert_eq!(apprewrite_core::DO_LOGOUT_MOBILE, api::DO_LOGOUT_MOBILE);
}

#[test]
fn wildcard_view_actions_and_the_verified_login_view() {
    assert_eq!(api::LOGIN_VIEW, "MainFlow.NPGoLogin");
    assert_eq!(sso::LOGIN_VIEW, api::LOGIN_VIEW);
    // Static catalogue says "*" for these; the live server needs a concrete view.
    for path in [
        sso::GET_REQUEST_DOMAIN,
        sso::GET_TOKEN,
        api::DO_LOGOUT,
        api::DO_LOGOUT_MOBILE,
        sso::UNIFIED_LOGOUT_URL,
    ] {
        assert_eq!(
            catalogue::find(path).unwrap().view_name,
            "*",
            "unexpected static view for {path}"
        );
    }
    assert_eq!(
        catalogue::find(sso::UNIFIED_LOGIN_URL).unwrap().view_name,
        api::LOGIN_VIEW
    );
}

#[test]
fn generated_files_match_the_json_source() {
    let data: Value = serde_json::from_str(CATALOGUE_JSON).unwrap();
    assert_eq!(
        catalogue::MODULE_VERSION_TOKEN,
        data["moduleVersionToken"].as_str().unwrap()
    );
    assert_eq!(
        catalogue::ANONYMOUS_CSRF,
        data["auth"]["csrf"]["anonymousToken"].as_str().unwrap()
    );
    assert!(
        catalogue::ANONYMOUS_CSRF.len() > 10,
        "anonymous CSRF constant must be the catalogue literal, not a placeholder"
    );
    for action in data["actions"].as_array().unwrap() {
        let path = action["path"].as_str().unwrap();
        let found = catalogue::find(path).expect(path);
        assert_eq!(found.api_version, action["apiVersion"].as_str().unwrap());
        assert_eq!(found.view_name, action["viewName"].as_str().unwrap());
    }
    for table in data["localTables"].as_array().unwrap() {
        let name = table["table"].as_str().unwrap();
        assert!(schema::SCHEMA.iter().any(|(t, _)| *t == name), "{name}");
    }
}
