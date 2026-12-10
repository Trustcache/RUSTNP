# App Rewrite — native reimplementation

A clean-room Rust reimplementation of the NPGo Android app (NP Go!, Ngee Ann
Polytechnic), built from static reverse engineering of `NPGo!-1.02.apkm`.

This is **not** a repackaged WebView. The app owns the OutSystems screen-service
protocol, DTOs, local store and UI; there is no JavaScript/React runtime in the
binary.

> Status: static-only MVP. The client has not been validated against
> `osapps.np.edu.sg`; live network access is off by default and no test opens a
> socket. See "Unverified" below before relying on it.

## Layout

```
App-Rewrite/
  crates/apprewrite-core/     protocol, 94-action catalogue, DTOs, auth, store, sync
  crates/apprewrite-app/      eframe/egui UI (Android NativeActivity)
  api-catalogue.json    machine-readable RE output (94 actions, 13 tables)
  ../work/reports/      RE dossier, platform/web reports, implementation notes
  ../work/RUST-ANDROID-PLAN.md
```

## Evidence

- `../work/reports/RE-DOSSIER.md` — consolidated findings.
- `../work/reports/A-android-platform.md` — native shell, plugins, SQLCipher,
  Keystore, pinning, push, signing.
- `../work/reports/B-web-app-and-api.md` — screens, flows, DTOs, 94-call
  catalogue, auth/sync.
- `../work/reports/api-catalogue.json` — generated source for the Rust catalogue.
- `../work/reports/CORE-IMPLEMENTATION.md` and `APP-IMPLEMENTATION.md` — build
  and test evidence for the Rust code.

Upstream target: version `1.02` / code `73`, Production host
`osapps.np.edu.sg`, OutSystems module `NPGo`, environment key
`0f9f662f-794e-4e7c-a0ea-c5ee74b3540a`.

This app's identity is `com.apprewrite.npgo` with the matching callback scheme.
The original app's package and attendance-QR scheme remain as compatibility
constants only where the school service or its QR codes require them.

## Build

Toolchain used here:

```bash
export CARGO_HOME=/root/.cargo RUSTUP_HOME=/root/.rustup
export JAVA_HOME=/root/jdk-21
export ANDROID_HOME=/root/android-sdk
export ANDROID_NDK_HOME=/root/android-sdk/ndk/27.2.12479018
export PATH=/root/.cargo/bin:$JAVA_HOME/bin:$PATH
```

Android is the only runnable build target. There is no desktop runner; host
builds exist only for target-independent tests and linting, using a no-op
platform shim with no test hooks.

Tests:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
```

Android APK:

```bash
cargo apk2 build --release -p apprewrite-app --lib
# build output: target/release/apk/apprewrite_app.apk (14,755,540 bytes, arm64-v8a only)
# tracked release copy: release/apprewrite-rust-release.apk
# release sha256: 3cbe80cb44d158abfcf3e90214c08e069824b11998c062c7dd0034c72a6b789d

# Optional example custom UI (overrides Exams at build time):
cargo apk2 build --release -p apprewrite-app --lib --features custom-ui
```

Custom UI feature, contract and authoring guide: [docs/custom-ui.md](docs/custom-ui.md).

The APK is debug-signed for verification. Replace the signing key before
distribution. It is non-debuggable and `usesCleartextTraffic=false`; `apksigner
verify --min-sdk-version 28` passes. Package `com.apprewrite.npgo`, minSdk 28,
targetSdk 35, `MainActivity` (a `NativeActivity` subclass, `singleTask`),
permissions INTERNET / POST_NOTIFICATIONS / CAMERA, deep-link scheme
`com.apprewrite.npgo`.

## What works

- **Core**: exact OutSystems request envelope, CSRF from the `nr2Users` cookie,
  cookie jar or manual session import, 94 generated actions, typed DTOs,
  manifest/version discovery, suspended-request polling, 13-table local store
  with atomic multi-table sync, SQLCipher feature, tests.
- **Microsoft SSO**: the primary sign-in opens `https://osapps.np.edu.sg/NPGo/`
  in the app-owned WebView, where "Login with email" reaches Microsoft and
  returns to the dashboard. Before loading, the WebView expires only the four
  allowlisted NPGo auth cookies (`nr1Users`, `nr2Users`, `ASP.NET_SessionId`,
  `Users.sid`); Microsoft IdP cookies are kept, so a previous Microsoft session
  can complete silently. A page is adopted when it is under `/NPGo/` with an
  `nr2Users` cookie, shows no login prompt, and is not `/NPGo/NPGoLogin`
  (login-URL and login-prompt gates). The site can set `nr2Users` for anonymous
  visitors too, so the headless refresh adopts only after the Microsoft round
  trip (or once the signed-in greeting renders); a returning dashboard is then
  adopted as soon as it commits or finishes painting. Adoption delivers the exact
  cookie header (`nativeOnWebSession`) to Rust, which adopts it via `user_info()`
  — no `GetToken`/`DoLoginMobile`, no authorization code.
  The dashboard's `Hello, …` name is read once with a single JS probe and passed
  with the cookies when available (fallback: `Signed in`; no page text or cookie
  values are logged). The WebView closes right after the hand-off, so
  `MainActivity` resumes; its eframe loop consumes the cookie slot, adopts the
  session and dispatches Home requests from the Rust worker. A cold launch
  restores a stored WebView session without a tap (bounded cookie-store
  warm-up). A stale session triggers one automatic refresh; closing the window
  leaves a clean retry state, and a refreshed session the server rejects before
  a healthy roles check is retried after a backoff (15 s, 45 s, 120 s, then
  every 300 s). A Settings toggle (`Direct SAML refresh`, on by default since
  2.3.0; existing installs are switched on once) mints the NPGo SAML entry URL first and loads that directly, skipping
  the NPGo page boot; the page flow remains the fallback when the mint fails or
  takes longer than 5 s. Diagnostics shows the running refresh's elapsed
  time, its entry point, and the last result with its end-to-end duration, and
  can start the real refresh on demand (`Simulate background refresh`). If the
  WebView jar has no Microsoft session, the IdP asks for credentials, which
  only the account owner can complete.
  The older server-minted authorize URL and callback-query path remain for
  manual paste and verification. Sign-out revokes the server session
  (`ActionDoLogout` + `ActionDoLogoutMobile`) and always clears local state.
- **UI**: login/session gate, Home, Timetable, Modules + classes, Attendance
  with Camera2 QR scanning and pinch-to-zoom, eCard, Notifications + quick polls,
  Exam results, Outstanding balance, Medical certificates (NPGo/NPAL list,
  details and two-step attachment submission), More, Diagnostics. A fresh
  launch offers only live sign-in (Microsoft / in-app web
  sign-in) and the session-import fallback. There is no demo mode, demo banner,
  demo navigation or sample data: screens start empty and are populated only
  by typed core calls after a live session, with manual callback paste available
  as a verification fallback.
- **Safety**: live network disabled by default; all calls go through the core;
  unknown server shapes fail closed with visible notices rather than invented
  values.
- **Request recovery**: every call has a 30 s wall-clock budget enforced by both
  reqwest and an outer `tokio::time::timeout`, mapped to a typed timeout error.
  Typed/raw calls run as tasks, so a slow Home request cannot block the worker
  or delay the next one; the UI keeps repainting while work is pending and has
  a 35 s watchdog that releases it even if no reply arrives. JSON 503 responses
  follow the shipped runtime (parse the envelope, skip version checks); the
  suspended-request poll uses the client-generated `OutSystems-Request-Token`
  and fails closed when the poll body shape is unknown.

## Unverified / known gaps

1. **Web sign-in run**: the site-root WebView flow follows the browser-verified
   "Login with email" path and adopts the resulting `nr2Users` cookie, but it
   has not been validated on a device. The legacy callback-query and manual
   session import paths remain available if the return leg is blocked.
2. **Server response shapes**: DTO field names come from the shipped client, but
   no response was observed live. Typed calls may return `Unverified`.
3. **Screens not yet ported**: PCM2 freshman enrolment/OTP (E2–E7), CT/exam
   detail and instruction, data-admin impersonation, SSO
   redirect/biometric-setup screens. IPL/OAL/tests still use a marked
   raw-response path.
4. **Platform features**: push registration/deep links, biometrics, photo
   rendering, calendar export and SQLCipher at rest are not wired end-to-end on
   Android. The store currently uses plain SQLite. Screenshots are intentionally
   allowed: this port does not set `FLAG_SECURE`, and the shipped app's
   screenshot guard is not ported.
5. **Release signing**: debug-signed for verification. The launcher icon is
   the custom ribbon-N mark (adaptive, round and themed/monochrome).
6. **Device coverage**: verified on an NX809J (Android 16) for Home, Timetable,
   Modules, More, Settings and Scan. Not exercised: SSO sign-in, sign-out/cookie
   clearing, attendance submission, reminder delivery and rotation. The OPPO
   CPH2689 was unreachable during verification.

## Next steps

1. Runtime validation of the Microsoft SSO round trip with a user-owned
   account/device, including the `.rust` callback hand-off.
2. Add the IdP/browser logout round trip (`User_GetUnifiedLogoutUrl`) so the
   browser session is also cleared; current sign-out revokes the server session
   only.
3. Port the remaining PCM2 screens; wire typed IPL/OAL/tests outputs.
4. Enable SQLCipher with Android Keystore key storage; add push/biometrics.
5. Production signing and release hardening.

## Legal / scope

This is an interoperability reimplementation built from a supplied application
package. Use it only with accounts and data you are authorized to access. It does
not bypass authentication, pinning or server-side authorization. The static
analysis phase made no network requests to the production service.
