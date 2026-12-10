# Custom UI extension (Rust)

## Overview

The App Rewrite custom UI is a **compile-time opt-in** that replaces **screen
bodies** inside the existing app shell. It does **not** replace app chrome,
navigation, the scanner, safe-area handling, login callbacks, platform behavior,
scrolling, or back/overlay policy. Those remain owned by `apprewrite-app` and
`apprewrite-platform`.

The feature is named `custom-ui`. It is off by default: a default
`cargo test --workspace` and a default Android APK behave exactly as before,
with an empty override registry and the original default screen bodies.

There is no runtime discovery, plugin loading, Python/JavaScript runtime,
dynamic library loading, build-script source generation, or widget-level
replacement. Custom UI is ordinary Rust code compiled into the app when the
feature is enabled.

## Architecture and dependency rules

```text
apprewrite-app ──optional (custom-ui)──→ apprewrite-ui-custom
    │                                  │
    │                                  └→ apprewrite-api, apprewrite-service,
    │                                     apprewrite-theme, apprewrite-ui-contract, egui
    └→ apprewrite-api, apprewrite-service, apprewrite-platform, apprewrite-theme, apprewrite-ui-contract
```

- `crates/apprewrite-app/Cargo.toml` declares `custom-ui = ["dep:apprewrite-ui-custom"]`;
  `apprewrite-ui-custom` is an optional dependency. Pass `--features custom-ui` to
  `cargo apk2` to enable it in the APK.
- `crates/apprewrite-ui-contract/Cargo.toml` depends only on `apprewrite-api`,
  `apprewrite-service`, and `egui`. It owns the override contract because `egui::Ui`
  may not enter the API or service crates, and because an app-owned contract
  would create an app ↔ custom cycle.
- `crates/apprewrite-ui-custom/Cargo.toml` depends **only** on `apprewrite-api`,
  `apprewrite-service`, `apprewrite-theme`, `apprewrite-ui-contract`, and `egui`.

A custom UI crate must **never** depend directly on `apprewrite-app`, `apprewrite-core`,
`apprewrite-platform`, or on the service's internal `live`, `storage`, or
`notifications` modules. A transitive dependency on core through API/service is
expected; a direct edge is not.

## Build and run

Set up the toolchain as described in the repository [README](../README.md).
Android is the only runnable target; there is no desktop runner.

Default Android release APK:

```bash
cargo apk2 build --release -p apprewrite-app
```

Custom Android release APK:

```bash
cargo apk2 build --release -p apprewrite-app --features custom-ui
```

Android is opt-in **per build**. `cargo-apk2` has no manifest-level feature
setting, so the feature must be passed on the command line. The default APK
path is unchanged: `target/release/apk/apprewrite_app.apk`. A custom-feature build
uses the same path, so install the intended APK deliberately.

## The override contract

`crates/apprewrite-ui-contract/src/lib.rs` defines the whole surface:

```rust
pub struct UiContext<'a> {
    pub service: &'a mut AppState,
}

pub enum ScreenResult {
    Declined,
    Rendered,
    Navigate(Screen),
}

pub trait ScreenOverride: 'static {
    fn render_screen(
        &mut self,
        screen: &Screen,
        ui: &mut Ui,
        cx: &mut UiContext<'_>,
    ) -> ScreenResult;
}
```

- `UiContext` gives one frame's live, mutable `apprewrite_service::AppState` as
  `cx.service`. The app clones the current `Screen` before constructing this
  context, so no route borrow is held while custom code runs.
- `ScreenResult::Declined` means "I do not claim this screen". It must not draw
  or issue commands.
- `ScreenResult::Rendered` means the body is complete. Later overrides and the
  default body do not run.
- `ScreenResult::Navigate(Screen)` means the body is complete and the app
  navigates to that destination exactly once. Return this instead of changing
  navigation state yourself; `OverrideRegistry::dispatch` calls
  `cx.service.navigate(destination)` once and stops dispatch.

`OverrideRegistry` stores overrides in registration order. `push` appends;
`dispatch`:

1. tries overrides in registration order;
2. stops at the first non-`Declined` result;
3. runs the app's default body **only** when every override declines; and
4. applies a `Navigate` destination, or an `Option<Screen>` returned by the
   default body, exactly once.

Dispatch clones no view data and catches no panics.

## Writing an override

Implement `ScreenOverride`, check the route first, read data through the
service, draw into the provided `Ui`, and return a result. This shortened
example matches the bundled `crates/apprewrite-ui-custom/src/lib.rs` Exams override:

```rust
use egui::Ui;
use apprewrite_api::Screen;
use apprewrite_theme as theme;
use apprewrite_ui_contract::{OverrideRegistry, ScreenOverride, ScreenResult, UiContext};

/// Register the composite override with the app-owned registry.
pub fn register(registry: &mut OverrideRegistry) {
    registry.push(CustomScreens);
}

struct CustomScreens;

impl ScreenOverride for CustomScreens {
    fn render_screen(
        &mut self,
        screen: &Screen,
        ui: &mut Ui,
        cx: &mut UiContext<'_>,
    ) -> ScreenResult {
        // Decline before drawing or issuing any command.
        if !matches!(screen, Screen::Exams) {
            return ScreenResult::Declined;
        }

        cx.service.auto_load_exams();
        let result = cx.service.exam_result(); // borrowed, not cloned

        theme::card().show(ui, |ui| {
            ui.label(
                egui::RichText::new(&result.career)
                    .font(theme::font_bold(21.0))
                    .color(theme::text_strong()),
            );
            theme::muted_text(ui, &result.program);
            if !result.exam_date.is_empty() {
                theme::muted_text(ui, format!("Exam period: {}", result.exam_date));
            }
        });

        ScreenResult::Rendered
    }
}
```

The full bundled example also draws GPA metrics with `theme::font_body`,
`theme::font_semi`, `theme::purple()`, `theme::SPACE_SM`, `theme::SPACE_MD`, and
`theme::section`, plus a module list from `result.modules`.

For navigation, return a result after drawing:

```rust
if theme::button(ui, "Go home", true) {
    return ScreenResult::Navigate(Screen::Home);
}
ScreenResult::Rendered
```

Registration is explicit and compile-time. The bundled crate exposes
`register(&mut OverrideRegistry)`; with `custom-ui` enabled, `apprewrite-app` calls it
in its app-owned `override_registry()` while building the registry at startup.
With the feature off, that registry is empty. Additional overrides use the same
`registry.push(...)` mechanism in registration order; there is no automatic
discovery.

`Screen` is a closed enum from `apprewrite_api`: `Login`, `Home`, `Timetable`,
`Modules`, `ModuleClasses(String)`, `Attendance`, `ECard`, `Notifications`,
`NotificationDetail(i64)`, `Exams`, `Balance`, `More`, `Settings`, and
`Diagnostics`. Only existing routes can be overridden; adding a new route needs
an additive API/navigation design, not a custom string route.

## Rules and lifecycle

- **Decline cleanly.** `Declined` must not draw widgets or issue commands. Check
  `screen` at the top of `render_screen`. If you drew, return `Rendered` (or
  `Navigate`); do not return `Declined`.
- **Instances persist.** `ScreenOverride: 'static` values are owned by the
  registry for the app's lifetime and receive `&mut self` each frame. An
  override can own ephemeral UI state (for example, a local toggle or a text
  buffer) across frames.
- **Scope mutable service borrows.** Do not hold a borrow of
  `cx.service` (or of `login_form_mut()`/`add_form_mut()`-style mutable getters)
  while calling another service command. End the borrow first:

  ```rust
  {
      let result = cx.service.exam_result();
      ui.label(&result.career);
  } // borrow ends here
  cx.service.navigate(Screen::Home);
  ```

- **Use getters instead of cloning view data.** Prefer borrowed getters such as
  `view()` and `exam_result()`. Do not clone the whole `ViewData` just to read a
  field. `home_classes()` deliberately returns an owned projected `Vec<UiClass>`.
- **No panic catching.** Dispatch does not wrap overrides in `catch_unwind`; a
  panic propagates. Keep override code panic-free for user-supplied data.
- **No shell replacement.** Header, bottom/side navigation, scrolling, safe
  areas, back/overlay handling, repaint scheduling, scanner launch, and login
  callbacks remain in the app/platform shell.
- **No arbitrary widget replacement.** Custom UI composes `egui` and
  `apprewrite-theme` for the screen body only. It does not replace default widgets
  globally, and the default body is private to `apprewrite-app`.

## Service surface available to custom screens

All `AppState` fields are private. Custom screens must use the typed public API
on `apprewrite_service::AppState`, defined in `crates/apprewrite-service/src/state/mod.rs`
(and `state/attendance.rs` for attendance helpers). Do not reach into live,
storage, or notification internals.

Representative read APIs:

- Session/identity: `is_logged_in()`, `is_live_enabled()`, `display_name()`,
  `role_name()`, `theme_choice()`, `show_diagnostics()`, `show_oal()`,
  `webview_rendering()`, `is_warming()`, `has_pending_work()`.
- Screen data: `view()`, `exam_result()`, `home_classes()`, `screen()`,
  `history()`, `status()`, `log()`, `last_error()`, `barcode()`,
  `timetable_notice()`.
- Timetable/library: `custom_classes()`, `saved_timetables()`, `saved_view()`,
  `selected_class()`, `class_details(key)`, `timetable_tests()`, and the
  `open_*` modal/library queries.
- Attendance/notifications: `attendance_loading()`, `attendance_summary()`,
  `attendance_message()`, `notification_page_size()`, `poll_status()`,
  `is_notification_acknowledged(id)`, `poll_choice(...)`.

Representative commands:

- Navigation: `navigate(screen)`, `back()`, `dismiss_overlay()`,
  `handle_back()`.
- Preferences: `set_theme(choice)`, `set_show_oal(bool)`,
  `set_show_diagnostics(bool)`, `set_webview_rendering(mode)`.
- One-shot loads: `auto_load_home()`, `auto_load_timetable()`,
  `auto_load_oal()`, `auto_load_exams()`, `auto_load_balance()`,
  `auto_load_modules()`, `auto_load_notifications()`, `ensure_card()`,
  `refresh_current_screen()`.
- Timetable edits/library: `add_custom_class()`, `delete_custom_class(key)`,
  `export_timetable_json()`, `import_timetable_from_text()`.
- Attendance/polls/notifications: `load_module_attendance(id)`,
  `open_attendance_remark()`, `submit_attendance_remark()`,
  `request_notification_page(max)`, `request_notification_detail(id)`,
  `acknowledge_notification(id)`, `submit_live_poll(id)`.

The typed view models live in `apprewrite_api::view` and `apprewrite_api::model`: `ViewData`
and its `student`, `classes`, `modules`, `term_period`, `attendance_*`,
`notifications`, `exam`, `balance_*`, and `notices` fields; plus `UiStudent`,
`UiClass`, `UiModule`, `UiTermPeriod`, `UiAttendanceClass`, `UiNotification`,
`UiPoll`, `UiExamResult`, `UiModuleResult`, `ClassKind`, `ThemeChoice`,
`SavedTimetable`, `TimetableTests`, `ClassDetailsState`, `UiError`, `Barcode`,
and `StorageInfo`. Use these types rather than reinterpreting raw server data.
There is no public getter for the authenticated session cookie or token; never
display or log credential/session fields from any form state.

Theme primitives are public in `apprewrite_theme` (`use apprewrite_theme as theme;`):
`card()`, `soft_card()`, `hero_frame()`, `button()`, `cta()`, `ghost()`,
`small_button()`, `muted_text()`, `section()`, `font_semi()`, `font_bold()`,
`font_body()`, colour accessors such as `purple()`, `purple_dark()`,
`text_strong()`, `muted()`, `background()`, and spacing/size constants such as
`SPACE_XS`, `SPACE_SM`, `SPACE_MD`, `SPACE_LG`, `SPACE_XL`, and
`MAX_CONTENT_WIDTH`. The host applies the persisted theme with `ThemePreference`
and `apply()` before painting; custom screens should use the accessors and not
reinstall fonts or reapply styles themselves.

Not exposed: core/network calls, direct platform APIs, direct storage access,
barcode texture cache, header/nav/widget replacement, new routes, and runtime
loading of external UI code. If an API is not listed as public on `AppState`,
`apprewrite-api`, or `apprewrite-theme`, it is not a custom UI surface.

## Testing and verification

The relevant tests are:

- `crates/apprewrite-ui-contract/src/lib.rs`: empty registry calls the default;
  all declines call the default once; first `Rendered`/`Navigate` stops later
  overrides and the default; navigation happens once; registration order is
  stable.
- `crates/apprewrite-app/src/app.rs` with `custom-ui`: `custom_ui_registers_and_claims_exams`
  and `custom_ui_declines_non_overridden_screens`; without the feature,
  `default_build_has_no_registered_overrides`.
- `crates/apprewrite-ui-custom/src/lib.rs`: `register_adds_the_composite_override` and
  `manifest_has_no_app_core_or_platform_dependency`.

Run:

```bash
cargo test --workspace
cargo test --workspace --features apprewrite-app/custom-ui
cargo clippy -p apprewrite-app --all-targets --features custom-ui -- -D warnings
cargo clippy -p apprewrite-app --all-targets -- -D warnings
```

Also build the Android APK both ways:

```bash
cargo apk2 build --release -p apprewrite-app
cargo apk2 build --release -p apprewrite-app --features custom-ui
```

With a feature-enabled build, smoke-test every non-overridden route to confirm
the default fallback still renders. The contract and custom crates can also be
linted directly with
`cargo clippy -p apprewrite-ui-contract -p apprewrite-ui-custom --all-targets -- -D warnings`.

## Limitations and troubleshooting

- **Override not visible.** The `custom-ui` feature was not enabled, or a
  default binary/APK was built and installed. Confirm the command line and
  rebuild; there is no runtime toggle.
- **Both custom and default bodies appear.** The override drew and then returned
  `ScreenResult::Declined`. Return `Rendered` after drawing, or decline before
  drawing anything.
- **Navigation not happening.** Return `ScreenResult::Navigate(Screen::…)`;
  dispatch applies it exactly once. Ad hoc UI state changes are not a
  navigation API. Note that `navigate()` is a no-op when the destination is
  already the current screen.
- **Borrow-checker errors around `UiContext.service`.** A mutable service borrow
  is still live when another command is called. Scope the borrow to the read or
  draw, then call the command.
- **No direct core/platform/storage/network access.** This is intentional. Use
  the public `AppState` commands; adding a direct dependency or reaching into
  service internals breaks the boundary.
- **Android feature is opt-in per build.** The APK produced by the default
  command has no custom override. Pass `--features custom-ui` to `cargo apk2`.
- **New screens cannot be added by custom UI alone.** `Screen` is closed; only
  existing routes can be overridden.

## Security and privacy

Never print, log, serialize, display, or otherwise expose cookies, tokens,
credential inputs, keystore contents, raw session data, or personal data from
diagnostics. Custom screens should read only the typed, user-facing view models
and display the fields they need. Do not add network, storage, login/session,
scanner, or notification-delivery responsibilities to custom UI; those stay in
their owning crates. Do not change authentication, pinning, or server-side
authorization from an override.

## Checklist for adding a screen override

1. Confirm the target route exists in `apprewrite_api::Screen`.
2. Add only the five allowed dependencies to your custom crate manifest.
3. Implement `ScreenOverride::render_screen`; check `screen` first and decline
   without drawing or commands for other routes.
4. Read data through `AppState` getters and commands; keep mutable borrows
   scoped.
5. Draw with `egui` and `apprewrite_theme` accessors; return `Rendered` or
   `ScreenResult::Navigate(...)`.
6. Register the override via `register(&mut OverrideRegistry)` / `push` in
   registration order; no runtime discovery.
7. Verify default fallback, feature-enabled tests, both Android builds, and the
   strict clippy command above.
