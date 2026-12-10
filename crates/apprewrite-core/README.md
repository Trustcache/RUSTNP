# apprewrite-core

Static-RE implementation of the NPGo 1.02 OutSystems screen-service protocol.
No code here contacts `osapps.np.edu.sg`; tests are fixture-only. Response
shapes not present in the bundle fail with `Error::Unverified`.

## Public API

- `ApiClient` — `production()` / `new(base)` / `with_session(base, cookie, csrf)`.
  Holds a reqwest 0.12 cookie jar; a manual `nr2Users` cookie + CSRF token is the
  development fallback. `set_module_version`, `set_locale`, `set_client_variables`,
  `clear_manual_session`, `fetch_manifest`, `fetch_latest_version`, `fetch_roles`
  and `poll_suspended` cover session/version management.
- App flows on `ApiClient`: `notifications(max_records)`, `notification_details(id)`,
  `submit_quick_poll`, `attendance_info`, `update_attendance_remarks[_class]`,
  `exam_results(career)`, `outstanding_balance`, `user_info`,
  `logout`, `finish_date_time`, `roles` and the E2–E7 enrolment helpers.
- Sync/notification action path constants: `GET_USER_SCHEDULE`, `GET_IPL_CLASSES`,
  `GET_OAL_CLASSES`, `SYNC_STUDENT_TESTS`, `SYNC_MODULE_LIST_PL`, `GET_CARD_INFO`,
  `TOGGLE_BIOMETRICS`, `HOME_UNREAD_REMINDER`, `ACKNOWLEDGE_NOTIFICATION`.
  Auth action constants plus `session_probe` / `validate_session` are re-exported
  at the crate root.
- Typed sync reads fail closed with `Error::Unverified` on missing/unobserved
  wrappers: `user_schedule()`, `module_list()`, `card_info()` (fields `student`,
  `current_date_time`), `home_unread_reminder()` (typed
  `StudentNotificationReminder` from the shipped model file),
  `acknowledge_notification(id)` and `toggle_biometrics(device_id, enable)`.
- `mc` — typed medical-certificate list (NPGo and NPAL), detail, dropdowns,
  feature toggles, file validation, creation and scan/submit. Attachment bytes
  stay in memory and are never logged.
- `auth` — pure request builders plus `prepare_sso`, `exchange_callback`,
  `login_mobile`, `redirection`, `bio_login`, `toggle_biometrics`, `logout`.
  The platform must open the IdP URL and pass the raw callback string back.
- `Store` / `SyncEngine` / `SyncUnit` — 13 `OSUSR_8CS_*` tables, KV/blobs,
  schema-version tracking, and atomic per-unit full replace (`sync_unit`,
  `sync_all`). `sync::should_refresh` implements
  `DataSyncOn < SyncFinishOn && now > SyncFinishOn`. The eCard blob keys are
  exactly `StudentPhoto` and `StudentBarcode` (confirmed in
  `NPGo.controller.js:79-80,2699-2700`); `sync::BINARY_KEY_PHOTO` /
  `BINARY_KEY_BARCODE` and a test pin this invariant.
- `model` — tolerant DTOs (exact server field names, unknown fields ignored,
  dates are strings). `catalogue` / `schema` are generated from
  `api-catalogue.json` (94 actions, 13 tables) and validated by `build.rs`.

## Build

```bash
cargo test -p apprewrite-core
cargo check -p apprewrite-core --features sqlcipher
python3 crates/apprewrite-core/tools/generate.py   # regenerate catalogue/schema
```

`sqlcipher` enables rusqlite's `bundled-sqlcipher-vendored-openssl`; the default
build uses bundled SQLite. The platform owns key storage and biometrics.
