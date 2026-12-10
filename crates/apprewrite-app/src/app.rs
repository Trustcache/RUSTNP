//! Application shell: routing, header, navigation and the frame loop.

use std::path::PathBuf;
use std::time::Duration;

use egui::{Align, Layout, Vec2};

use crate::{color_themes, screens, updater, widgets};
use apprewrite_api::Barcode;
use apprewrite_api::model::ThemeChoice;
use apprewrite_platform::{Insets, window_insets};
use apprewrite_service::state::AppState;
use apprewrite_theme::{self as theme, ThemePreference};
use apprewrite_ui_contract::{OverrideRegistry, UiContext};

/// App-owned mapping from the persisted API choice onto the theme boundary.
fn theme_preference(choice: ThemeChoice) -> ThemePreference {
    match choice {
        ThemeChoice::System => ThemePreference::System,
        ThemeChoice::Light => ThemePreference::Light,
        ThemeChoice::Dark => ThemePreference::Dark,
    }
}

enum PromptAction {
    None,
    Update(updater::UpdateInfo),
    OpenSettings,
    RetryInstall,
    Retry,
    Close,
}

#[cfg(feature = "custom-ui")]
fn override_registry() -> OverrideRegistry {
    let mut registry = OverrideRegistry::new();
    apprewrite_ui_custom::register(&mut registry);
    registry
}

#[cfg(not(feature = "custom-ui"))]
fn override_registry() -> OverrideRegistry {
    OverrideRegistry::new()
}

pub struct NpgoApp {
    state: AppState,
    /// Screen-body overrides, in deterministic registration order; empty unless
    /// the `custom-ui` feature registered an implementation at startup.
    overrides: OverrideRegistry,
    styled: bool,
    /// Effective theme last applied. Tracked (not just the preference) so an
    /// OS light/dark switch reapplies while `System` is active.
    applied_theme: Option<egui::Theme>,
    /// Host-supplied custom palette; wins over the named theme in Settings.
    /// `applied_custom` holds the values last applied.
    host_palette: Option<theme::CustomPalette>,
    applied_custom: theme::CustomPalette,
    applied_palette: u64,
    /// Insets are re-read from the platform every frame; only the derived
    /// point margin is cached, keyed by the raw pixel values and ppp.
    last_insets: Insets,
    last_ppp: f32,
    safe_area: egui::Margin,
    /// Bar icon appearance last accepted by the platform; `None` retries.
    system_bars_dark: Option<bool>,
    barcode: widgets::BarcodeCache,
    barcode_source: Option<Barcode>,
    /// Pull-to-refresh gesture over the current screen's scroll body.
    pull: widgets::PullRefresh,
    scroll_at_top: bool,
    /// Screen the scroll/pull state belongs to, so a route change starts fresh.
    scroll_screen: Option<apprewrite_api::Screen>,
    /// In-app update check. The daily check runs once per process; a manual
    /// request from Settings always runs.
    updater: updater::Updater,
    update_modal_open: bool,
    update_checked_this_run: bool,
}

impl NpgoApp {
    pub fn new(android_data_dir: Option<PathBuf>) -> Self {
        Self {
            state: AppState::new(android_data_dir),
            overrides: override_registry(),
            styled: false,
            applied_theme: None,
            host_palette: None,
            applied_custom: theme::CustomPalette::default(),
            applied_palette: 0,
            last_insets: Insets::ZERO,
            last_ppp: 0.0,
            safe_area: egui::Margin::ZERO,
            system_bars_dark: None,
            barcode: widgets::BarcodeCache::default(),
            barcode_source: None,
            pull: widgets::PullRefresh::default(),
            scroll_at_top: true,
            scroll_screen: None,
            updater: updater::Updater::default(),
            update_modal_open: false,
            update_checked_this_run: false,


        }
    }

    /// Replace the host-supplied custom palette. The next `apply_theme` pass
    /// picks it up; `System` resolution is unaffected.
    pub fn set_custom_palette(&mut self, custom: theme::CustomPalette) {
        self.host_palette = Some(custom);
    }

    /// Apply the persisted theme choice. `System` resolves through the
    /// platform/context, so an OS theme change reapplies the palette too.
    /// Callers apply this before the first pass (from the eframe creation
    /// context) so the frame does not inherit egui's dark fallback style.
    pub(crate) fn apply_theme(&mut self, ctx: &egui::Context) {
        let preference = theme_preference(self.state.theme_choice());
        let platform_dark = apprewrite_platform::system_dark_mode();
        let effective = theme::effective_theme(ctx, preference, platform_dark);
        let desired = self
            .host_palette
            .unwrap_or_else(|| color_themes::palette(self.state.color_theme()));
        if !self.styled
            || self.applied_theme != Some(effective)
            || self.applied_custom != desired
            || self.applied_palette != theme::palette_version()
        {
            theme::apply_custom(ctx, preference, platform_dark, desired);
            self.styled = true;
            self.applied_theme = Some(effective);
            self.applied_custom = desired;
            self.applied_palette = theme::palette_version();
            // The root `Ui` style was captured before this point; request
            // another pass so the new global style is painted, else an idle
            // app stays on egui's default dark style.
            ctx.request_repaint();
        }
    }

    /// Android back arrives via several paths (Java fallback flag, or
    /// android-activity/winit delivering `BrowserBack` to egui). Hardware,
    /// browser back and Escape share one order: dismiss the top overlay,
    /// navigate back, or stay put. The 3-dot popup owns its own Escape.
    fn handle_back(&mut self, ctx: &egui::Context) {
        let hardware = apprewrite_platform::take_back_pressed();
        let browser_back = ctx.input(|input| input.key_pressed(egui::Key::BrowserBack));
        let back = hardware || browser_back;
        if back && egui::Popup::is_any_open(ctx) {
            // The kebab/saved-menu popup (if any) is the topmost surface.
            egui::Popup::close_all(ctx);
            ctx.request_repaint();
            return;
        }
        let escape = !back
            && !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if back || escape {
            self.state.handle_back();
            ctx.request_repaint();
        }
    }

    /// Live system-bar/cutout padding for the whole UI. Read every frame so
    /// rotation and cutout changes take effect; cache only the conversion.
    fn safe_area_margin(&mut self, pixels_per_point: f32) -> egui::Margin {
        let insets = window_insets();
        if insets != self.last_insets || pixels_per_point != self.last_ppp {
            self.last_insets = insets;
            self.last_ppp = pixels_per_point;
            self.safe_area = insets.to_points(pixels_per_point);
        }
        self.safe_area
    }

    /// Keep the status/navigation bar icons legible over the app background.
    /// Only a changed palette (or a failed earlier attempt) reaches the JNI.
    fn sync_system_bars(&mut self) {
        let dark = theme::is_dark();
        if self.system_bars_dark == Some(dark) {
            return;
        }
        if apprewrite_platform::set_system_bars_dark(dark).is_ok() {
            self.system_bars_dark = Some(dark);
        }
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    fn sync_barcode(&mut self) {
        let source = self.state.barcode();
        if source != self.barcode_source.as_ref() {
            self.barcode
                .set_png(source.map(|barcode| barcode.png.clone()));
            self.barcode_source = source.cloned();
        }
    }

    /// Kick off a manifest check. A manual check opens the prompt immediately
    /// so the user sees the spinner; an automatic check stays silent until a
    /// newer version is found.
    fn start_update_check(&mut self, manual: bool) {
        if self.updater.phase().is_busy() {
            return;
        }
        let installed = apprewrite_platform::app_version_code();
        if installed == 0 {
            if manual {
                self.updater
                    .fail("This build cannot read its installed version.");
                self.update_modal_open = true;
            }
            return;
        }
        self.update_modal_open = manual;
        self.updater.start_check(installed, manual);
    }

    /// Daily check plus queued manual requests. The daily attempt is recorded
    /// before the network call, so an offline launch does not retry on every
    /// frame or every relaunch the same day.
    fn poll_update(&mut self) {
        if self.updater.poll() {
            match self.updater.phase() {
                updater::Phase::Available(_)
                | updater::Phase::NeedsPermission(_)
                | updater::Phase::Ready(_) => {
                    self.update_modal_open = true;
                }
                updater::Phase::UpToDate | updater::Phase::Failed(_) if self.updater.manual() => {
                    self.update_modal_open = true;
                }
                _ => {}
            }
        }
        if !self.update_checked_this_run {
            let installed = apprewrite_platform::app_version_code();
            // The version read is off-thread; treat "not yet known" as a retry
            // on the next frame rather than skipping the daily check entirely.
            if installed > 0 {
                self.update_checked_this_run = true;
                let now = chrono::Utc::now().timestamp();
                if updater::Updater::should_auto_check(self.state.last_update_check(), now) {
                    self.state.set_last_update_check(now);
                    self.updater.start_check(installed, false);
                }
            }
        }
        if self.state.take_update_check_request() {
            self.start_update_check(true);
        }
    }

    fn update_prompt(&mut self, ctx: &egui::Context) {
        if !self.update_modal_open {
            return;
        }
        let phase = self.updater.phase().clone();
        let progress = self.updater.progress();
        if matches!(phase, updater::Phase::Idle) {
            self.update_modal_open = false;
            return;
        }
        let mut action = PromptAction::None;
        let modal_id = egui::Id::unique("npgo_update_prompt");
        let modal = egui::Modal::new(modal_id)
            .area(
                egui::Modal::default_area(modal_id)
                    .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO),
            )
            .frame(theme::card())
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 56.0).clamp(240.0, 388.0));
            ui.label(
                egui::RichText::new("Software update")
                    .font(theme::font_bold(20.0))
                    .color(theme::text_strong()),
            );
            ui.add_space(6.0);
            match &phase {
                updater::Phase::Checking => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new("Checking for updates…")
                                .font(theme::font_body(13.5))
                                .color(theme::text()),
                        );
                    });
                }
                updater::Phase::UpToDate => {
                    ui.label(
                        egui::RichText::new("You're up to date.")
                            .font(theme::font_semi(14.0))
                            .color(theme::text_strong()),
                    );
                    ui.add_space(3.0);
                    widgets::caption(
                        ui,
                        &format!("NPGo {} is the newest version.", env!("CARGO_PKG_VERSION")),
                    );
                }
                updater::Phase::Available(info) => {
                    ui.label(
                        egui::RichText::new(format!("Version {} is available.", info.version_name))
                            .font(theme::font_semi(14.0))
                            .color(theme::text_strong()),
                    );
                    if !info.summary.is_empty() {
                        ui.add_space(8.0);
                        for line in info.summary.lines() {
                            ui.label(
                                egui::RichText::new(format!("• {line}"))
                                    .font(theme::font_body(12.5))
                                    .color(theme::text()),
                            );
                        }
                    }
                }
                updater::Phase::NeedsPermission(info) => {
                    ui.label(
                        egui::RichText::new("Permission needed")
                            .font(theme::font_semi(14.0))
                            .color(theme::text_strong()),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "Android needs permission before it can install version {}. Allow NPGo on the next screen, then come back and tap Try again.",
                            info.version_name
                        ))
                        .font(theme::font_body(12.5))
                        .color(theme::text()),
                    );
                }
                updater::Phase::Downloading(info) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new(format!(
                                "Downloading version {}…",
                                info.version_name
                            ))
                            .font(theme::font_body(13.5))
                            .color(theme::text()),
                        );
                    });
                    ui.add_space(8.0);
                    if let Some(percent) = progress {
                        widgets::progress(
                            ui,
                            "Downloaded",
                            f32::from(percent) / 100.0,
                            theme::primary(),
                        );
                        ui.add_space(6.0);
                    }
                    widgets::caption(
                        ui,
                        "The package is checked against its published SHA-256 before it is opened.",
                    );
                }
                updater::Phase::Ready(info) => {
                    ui.label(
                        egui::RichText::new("Ready to install")
                            .font(theme::font_semi(14.0))
                            .color(theme::text_strong()),
                    );
                    ui.add_space(3.0);
                    widgets::caption(
                        ui,
                        &format!(
                            "Confirm version {} in Android's installer. Your data stays on this device.",
                            info.version_name
                        ),
                    );
                }
                updater::Phase::Failed(reason) => {
                    ui.label(
                        egui::RichText::new("Update check failed")
                            .font(theme::font_semi(14.0))
                            .color(theme::danger()),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        egui::RichText::new(reason)
                            .font(theme::font_body(12.5))
                            .color(theme::text()),
                    );
                }
                updater::Phase::Idle => {}
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| match &phase {
                updater::Phase::Checking | updater::Phase::Downloading(_) => {}
                updater::Phase::Available(info) => {
                    let label = if cfg!(target_os = "ios") {
                        "Download IPA"
                    } else {
                        "Update now"
                    };
                    if theme::button(ui, label, true) {
                        action = PromptAction::Update(info.clone());
                    }
                    ui.add_space(6.0);
                    if theme::button(ui, "Later", false) {
                        action = PromptAction::Close;
                    }
                }
                updater::Phase::NeedsPermission(_) => {
                    if theme::button(ui, "Open settings", true) {
                        action = PromptAction::OpenSettings;
                    }
                    ui.add_space(6.0);
                    if theme::button(ui, "Try again", false) {
                        action = PromptAction::RetryInstall;
                    }
                }
                updater::Phase::Failed(_) => {
                    if theme::button(ui, "Try again", true) {
                        action = PromptAction::Retry;
                    }
                    ui.add_space(6.0);
                    if theme::button(ui, "Close", false) {
                        action = PromptAction::Close;
                    }
                }
                _ => {
                    if theme::button(ui, "Close", true) {
                        action = PromptAction::Close;
                    }
                }
            });
            });
        let dismiss = modal.should_close();

        if dismiss || matches!(action, PromptAction::Close) {
            self.update_modal_open = false;
            self.updater.dismiss();
            return;
        }
        match action {
            PromptAction::Update(info) => {
                self.updater.start_update(info);
                if matches!(self.updater.phase(), updater::Phase::NeedsPermission(_)) {
                    apprewrite_platform::open_install_permission_settings();
                }
                self.update_modal_open = true;
            }
            PromptAction::RetryInstall => self.updater.retry_install(),
            PromptAction::OpenSettings => apprewrite_platform::open_install_permission_settings(),
            PromptAction::Retry => self.start_update_check(true),
            PromptAction::None | PromptAction::Close => {}
        }
    }

    /// Scroll body shared by phone and tablet layouts. Renders the current
    /// screen through the override registry; the screen is cloned before
    /// `UiContext` borrows the service mutably.
    fn show_scroll_body(
        &mut self,
        ui: &mut egui::Ui,
        scroll_id: &apprewrite_api::Screen,
        max_height: Option<f32>,
    ) -> bool {
        let screen = self.state.screen().clone();
        let busy = self.state.has_pending_work();
        let Self {
            state,
            overrides,
            barcode,
            pull,
            scroll_at_top,
            ..
        } = self;
        let mut cx = UiContext {
            service: state,
            palette: theme::palette(),
        };
        let (_, triggered) = widgets::PullRefresh::body(
            ui,
            ("screen_scroll", scroll_id),
            pull,
            scroll_at_top,
            max_height,
            busy,
            |ui| {
                overrides.dispatch(&screen, ui, &mut cx, |_screen, ui, cx| {
                    screens::default_ui(ui, cx.service, barcode)
                });
            },
        );
        triggered
    }

    /// Per-frame poll. Deliberately idempotent: at most one `FinishSso` is
    /// dispatched per browser round-trip.
    pub fn update(&mut self) {
        self.poll_update();
        // Lifecycle resume is app-wide: Android reports it even while the QR
        // scanner (a separate activity) is on top, so data refresh must not
        // wait for the user to open Home.
        if apprewrite_platform::take_resumed() {
            self.state.on_app_resume();
        }
        self.state.poll_web_session();
        self.state.poll_sso_callback();
        // Launch/resume: adopt a stored WebView session without a tap. The
        // state machine attempts this only once per process.
        self.state.poll_auto_login();
        self.state.poll_session_health();
        // Shared dashboard refresh on a resume or timer, whichever screen is
        // showing. Home's own render autoload remains as a cheap no-op guard.
        self.state.poll_app_refresh();
        // Home attendance pills are re-read app-wide so an admin change
        // reaches Home whichever screen is open.
        self.state.poll_home_status();
        // A QR scanned by either the in-app camera or an external VIEW intent
        // may arrive on any screen, including the login gate.
        self.state.poll_attendance_scan();
        self.state.poll_pending_scan();
        if let Some((ticket, picked)) = apprewrite_platform::take_mc_pick() {
            self.state.apply_mc_pick(ticket, picked);
        }
        // A downloaded attachment is handed straight to the system save dialog;
        // the bytes are dropped from the shell as soon as the ticket exists.
        if let Some(download) = self.state.mc_mut().take_download() {
            match apprewrite_platform::save_mc_file(&download.name, &download.mime, &download.bytes)
            {
                Ok(ticket) => self.state.mc_mut().begin_save(ticket),
                Err(error) => self.state.mc_mut().fail_save(error),
            }
        }
        if let Some((ticket, result)) = apprewrite_platform::take_mc_saved() {
            self.state.mc_mut().finish_save(ticket, result);
        }
        // The Android document picker writes the chosen splash file itself;
        // all the UI needs is a reload once the picker reports back.
        if apprewrite_platform::take_splash_gif_changed() {
            self.state.reload_splash_gif();
        }
    }
}

impl eframe::App for NpgoApp {
    /// eframe 0.37's pre-UI logic hook (the `update` point for this version).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update();
        // Keep rendering while a worker call, sign-in round-trip or platform
        // read is in flight; the launch warm-up also needs frames to retry the
        // WebView jar.
        if self.state.has_pending_work() || self.state.is_warming() {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else if self.updater.phase().is_busy() {
            ctx.request_repaint_after(Duration::from_millis(200));
        } else if let Some(delay) = [
            self.state.session_health_repaint_after(),
            self.state.home_status_repaint_after(),
        ]
        .into_iter()
        .flatten()
        .min()
        {
            ctx.request_repaint_after(delay);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.update();
        apprewrite_platform::register_repaint_context(ui.ctx());
        self.apply_theme(ui.ctx());
        self.sync_system_bars();
        self.state.drain_replies();
        self.sync_barcode();
        self.handle_back(ui.ctx());

        let wide = ui.available_width() >= 760.0;
        let unread = screens::unread_count(&self.state);
        // Each screen owns its scroll position; without this salt, opening
        // Settings from a scrolled More list would hide the heading.
        let scroll_id = self.state.screen().clone();
        if self.scroll_screen.as_ref() != Some(&scroll_id) {
            self.scroll_screen = Some(scroll_id.clone());
            self.scroll_at_top = true;
            self.pull.reset();
        }
        let mut nav_action: Option<widgets::NavAction> = None;
        let mut pull_refresh = false;

        let mut panel_frame = egui::Frame::central_panel(ui.style())
            .fill(theme::background())
            .inner_margin(egui::Margin {
                left: 20,
                right: 20,
                top: 16,
                bottom: 0,
            });
        panel_frame.inner_margin =
            panel_frame.inner_margin + self.safe_area_margin(ui.ctx().pixels_per_point());
        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                let full_width = ui.available_width();
                let full_height = ui.available_height();
                let content_width = full_width.min(theme::MAX_CONTENT_WIDTH);
                let side = ((full_width - content_width) / 2.0).max(0.0);

                if !wide {
                    ui.set_max_width(content_width);
                    // A real bottom panel owns the split: the scroll area
                    // receives exactly the remaining height and the navigation
                    // keeps its own full-width interaction surface.
                    egui::Panel::bottom("apprewrite_mobile_nav")
                        .show_separator_line(false)
                        .frame(egui::Frame::new().fill(theme::background()).inner_margin(
                            egui::Margin {
                                left: 0,
                                right: 0,
                                top: 8,
                                bottom: 16,
                            },
                        ))
                        .show(ui, |ui| {
                            if let Some(action) = widgets::nav(ui, self.state.screen(), unread) {
                                nav_action = Some(action);
                            }
                        });
                    pull_refresh = self.show_scroll_body(ui, &scroll_id, None);
                } else {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if side > 0.5 {
                            ui.add_space(side);
                        }
                        ui.allocate_ui_with_layout(
                            Vec2::new(content_width, full_height),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(content_width);
                                ui.set_max_width(content_width);
                                if let Some(action) = widgets::nav(ui, self.state.screen(), unread)
                                {
                                    nav_action = Some(action);
                                }
                                ui.add_space(10.0);
                                let body_height = (ui.available_height()).max(160.0);
                                pull_refresh =
                                    self.show_scroll_body(ui, &scroll_id, Some(body_height));
                            },
                        );
                    });
                }
            });

        if pull_refresh && !self.state.has_pending_work() {
            self.state.refresh_current_screen();
            if self.state.has_pending_work() {
                self.pull.refresh_started(ui.ctx());
            }
        }
        if let Some(action) = nav_action {
            match action {
                widgets::NavAction::Screen(screen) => self.state.navigate(screen),
                widgets::NavAction::ScanAttendance => screens::scan_attendance(&mut self.state),
            }
        }
        self.update_prompt(ui.ctx());
        widgets::keep_ime_while_clipped(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apprewrite_api::Screen;

    #[test]
    fn pull_refresh() {
        // The helper mirrors the event-loop inputs explicitly so each test case
        // reads as one gesture; grouping them would hide what is being varied.
        #[allow(clippy::too_many_arguments)]
        fn frame(
            ctx: &egui::Context,
            pull: &mut widgets::PullRefresh,
            at_top: &mut bool,
            triggered: &mut bool,
            screen_rect: egui::Rect,
            time: f64,
            events: Vec<egui::Event>,
            busy: bool,
        ) {
            let input = egui::RawInput {
                screen_rect: Some(screen_rect),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let (_, did) =
                    widgets::PullRefresh::body(ui, "pull-test", pull, at_top, None, busy, |ui| {
                        ui.label("short page");
                    });
                *triggered |= did;
            });
            output.textures_delta.clear();
        }

        fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            }
        }

        let long = Vec2::new(0.0, 520.0);
        let short = Vec2::new(0.0, 18.0);
        let sideways = Vec2::new(280.0, 85.0);
        for (drag, release, cancelled, busy, expected) in [
            (long, long, false, false, true),
            (long, short, false, false, false),
            (short, short, false, false, false),
            (sideways, sideways, false, false, false),
            (long, long, true, false, false),
            (long, long, false, true, false),
        ] {
            let ctx = egui::Context::default();
            let mut pull = widgets::PullRefresh::default();
            let mut at_top = true;
            let mut triggered = false;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(430.0, 900.0));
            // Register a touch screen so egui enables drag-to-scroll (its default
            // is touch-only), then let the first frame lay out the body and its
            // one-point slack.
            let touch = |phase| egui::Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(0),
                phase,
                pos: egui::pos2(1.0, 1.0),
                force: None,
            };
            frame(
                &ctx,
                &mut pull,
                &mut at_top,
                &mut triggered,
                screen,
                0.0,
                vec![touch(egui::TouchPhase::Start), touch(egui::TouchPhase::End)],
                busy,
            );
            // One more idle frame registers the scroll body's drag widget before
            // the press, exactly as a user opening a page and then pulling does.
            frame(
                &ctx,
                &mut pull,
                &mut at_top,
                &mut triggered,
                screen,
                0.05,
                vec![],
                busy,
            );
            let start = egui::pos2(2.0, 300.0);
            frame(
                &ctx,
                &mut pull,
                &mut at_top,
                &mut triggered,
                screen,
                0.1,
                vec![egui::Event::PointerMoved(start), pointer(start, true)],
                busy,
            );
            frame(
                &ctx,
                &mut pull,
                &mut at_top,
                &mut triggered,
                screen,
                0.2,
                vec![egui::Event::PointerMoved(start + drag)],
                busy,
            );
            let mut events = vec![pointer(start + release, false)];
            if cancelled {
                events.push(touch(egui::TouchPhase::Cancel));
            }
            frame(
                &ctx,
                &mut pull,
                &mut at_top,
                &mut triggered,
                screen,
                0.3,
                events,
                busy,
            );

            assert_eq!(
                triggered, expected,
                "drag {drag:?}, release {release:?}, cancelled {cancelled}, busy {busy}"
            );
        }
    }

    #[test]
    fn api_theme_choices_map_onto_theme_preferences() {
        assert_eq!(
            theme_preference(ThemeChoice::System),
            ThemePreference::System
        );
        assert_eq!(theme_preference(ThemeChoice::Light), ThemePreference::Light);
        assert_eq!(theme_preference(ThemeChoice::Dark), ThemePreference::Dark);
    }

    #[test]
    fn platform_dark_hint_only_overrides_the_system_preference() {
        let ctx = egui::Context::default();
        assert_eq!(
            theme::effective_theme(&ctx, ThemePreference::System, Some(true)),
            egui::Theme::Dark
        );
        assert_eq!(
            theme::effective_theme(&ctx, ThemePreference::System, Some(false)),
            egui::Theme::Light
        );
        assert_eq!(
            theme::effective_theme(&ctx, ThemePreference::Light, Some(true)),
            egui::Theme::Light
        );
        assert_eq!(
            theme::effective_theme(&ctx, ThemePreference::Dark, Some(false)),
            egui::Theme::Dark
        );
    }

    #[test]
    fn app_starts_on_login() {
        let app = NpgoApp::new(None);
        assert_eq!(app.state().screen(), &Screen::Login);
        assert!(app.state().is_live_enabled());
    }

    #[test]
    fn desktop_has_no_system_bar_safe_area() {
        let mut app = NpgoApp::new(None);
        assert_eq!(app.safe_area_margin(3.25), egui::Margin::ZERO);
    }

    fn report_system_theme(ctx: &egui::Context, theme: egui::Theme) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(430.0, 900.0),
            )),
            system_theme: Some(theme),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |_| {});
        output.textures_delta.clear();
    }

    /// Isolated app data so settings writes never touch the developer profile.
    fn fresh_app(tag: &str) -> NpgoApp {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-app-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        NpgoApp::new(Some(dir))
    }

    #[test]
    fn app_reapplies_when_theme_resolution_changes() {
        let ctx = egui::Context::default();
        let mut app = fresh_app("theme");
        assert_eq!(app.state.theme_choice(), ThemeChoice::System);

        report_system_theme(&ctx, egui::Theme::Light);
        app.apply_theme(&ctx);
        assert_eq!(app.applied_theme, Some(egui::Theme::Light));
        assert!(!theme::is_dark());

        // An explicit choice applies on the next frame, as Settings does.
        app.state.set_theme(ThemeChoice::Dark);
        app.apply_theme(&ctx);
        assert_eq!(app.applied_theme, Some(egui::Theme::Dark));
        assert!(theme::is_dark());

        // Back to System while the OS reports dark keeps the dark palette.
        report_system_theme(&ctx, egui::Theme::Dark);
        app.state.set_theme(ThemeChoice::System);
        app.apply_theme(&ctx);
        assert_eq!(app.applied_theme, Some(egui::Theme::Dark));
        assert!(theme::is_dark());

        // The OS switches to light: still `System`, but the resolved theme
        // changes, so the app must reapply the light palette.
        report_system_theme(&ctx, egui::Theme::Light);
        app.apply_theme(&ctx);
        assert_eq!(app.applied_theme, Some(egui::Theme::Light));
        assert!(!theme::is_dark());
    }

    #[test]
    fn app_applies_a_custom_palette_and_repaints_when_it_changes() {
        let ctx = egui::Context::default();
        let mut app = fresh_app("custom-palette");
        report_system_theme(&ctx, egui::Theme::Light);

        let first = egui::Color32::from_rgb(0x12, 0x34, 0x56);
        app.set_custom_palette(theme::CustomPalette {
            light: theme::PaletteOverrides {
                primary: Some(first),
                ..Default::default()
            },
            ..Default::default()
        });
        app.apply_theme(&ctx);
        assert_eq!(theme::primary(), first);
        assert_eq!(app.applied_custom, app.host_palette.unwrap());

        let second = egui::Color32::from_rgb(0x65, 0x43, 0x21);
        app.set_custom_palette(theme::CustomPalette {
            light: theme::PaletteOverrides {
                primary: Some(second),
                ..Default::default()
            },
            ..Default::default()
        });
        app.apply_theme(&ctx);
        assert_eq!(theme::primary(), second);
        assert_eq!(app.applied_custom, app.host_palette.unwrap());
    }

    #[test]
    fn app_applies_the_color_theme_selected_in_settings() {
        let ctx = egui::Context::default();
        let mut app = fresh_app("color-theme");
        report_system_theme(&ctx, egui::Theme::Light);
        app.apply_theme(&ctx);
        assert_eq!(
            theme::primary(),
            egui::Color32::from_rgb(0x5b, 0x3f, 0xc4),
            "a fresh app starts on Classic"
        );

        app.state.set_color_theme("cobalt", "Cobalt");
        app.apply_theme(&ctx);
        assert_eq!(
            theme::primary(),
            egui::Color32::from_rgb(0x1c, 0x3f, 0xaa),
            "Cobalt's light primary is applied"
        );

        app.state.set_color_theme("azure_sky", "Azure Sky");
        app.apply_theme(&ctx);
        assert_eq!(
            theme::primary(),
            egui::Color32::from_rgb(0x08, 0x52, 0xa0),
            "switching themes re-applies without a restart"
        );

        app.state.set_color_theme("forest", "Forest");
        app.apply_theme(&ctx);
        assert_eq!(theme::primary(), egui::Color32::from_rgb(0x22, 0x64, 0x40));

        report_system_theme(&ctx, egui::Theme::Dark);
        app.apply_theme(&ctx);
        assert_eq!(theme::primary(), egui::Color32::from_rgb(0x85, 0xcc, 0x98));

        report_system_theme(&ctx, egui::Theme::Light);
        app.state.set_color_theme("classic", "Classic");
        app.apply_theme(&ctx);
        assert_eq!(
            theme::primary(),
            egui::Color32::from_rgb(0x5b, 0x3f, 0xc4),
            "Classic restores the built-in primary"
        );
    }

    fn run_with_browser_back(ctx: &egui::Context, app: &mut NpgoApp) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(430.0, 900.0),
            )),
            events: vec![egui::Event::Key {
                key: egui::Key::BrowserBack,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.handle_back(ui.ctx()));
        output.textures_delta.clear();
    }

    #[test]
    fn browser_back_navigates_back_through_history() {
        let ctx = egui::Context::default();
        let mut app = NpgoApp::new(None);
        app.state.set_screen_fixture(Screen::Home);
        app.state.navigate(Screen::Settings);
        assert_eq!(app.state.screen(), &Screen::Settings);

        run_with_browser_back(&ctx, &mut app);
        assert_eq!(app.state.screen(), &Screen::Home);
    }

    #[test]
    fn browser_back_dismisses_an_overlay_before_navigating() {
        let ctx = egui::Context::default();
        let mut app = NpgoApp::new(None);
        app.state.set_screen_fixture(Screen::Home);
        app.state.navigate(Screen::Timetable);
        app.state.open_import_modal();

        run_with_browser_back(&ctx, &mut app);
        assert!(!app.state.import_open(), "overlay closes first");
        assert_eq!(
            app.state.screen(),
            &Screen::Timetable,
            "history is untouched"
        );
    }

    #[cfg(not(feature = "custom-ui"))]
    #[test]
    fn default_build_has_no_registered_overrides() {
        let app = NpgoApp::new(None);
        assert!(app.overrides.is_empty());
    }

    #[cfg(feature = "custom-ui")]
    fn fresh_state(tag: &str) -> AppState {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-app-custom-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        AppState::new(Some(dir))
    }

    #[cfg(feature = "custom-ui")]
    fn run_registry(
        registry: &mut OverrideRegistry,
        state: &mut AppState,
        screen: Screen,
        default_calls: &mut usize,
    ) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(430.0, 900.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let mut cx = UiContext {
                service: &mut *state,
                palette: theme::palette(),
            };
            registry.dispatch(&screen, ui, &mut cx, |_, _, _| {
                *default_calls += 1;
                None
            });
        });
        output.textures_delta.clear();
    }

    #[cfg(feature = "custom-ui")]
    #[test]
    fn custom_ui_registers_and_claims_exams() {
        let mut registry = OverrideRegistry::new();
        apprewrite_ui_custom::register(&mut registry);
        assert!(!registry.is_empty());

        let mut state = fresh_state("exams");
        state.set_screen_fixture(Screen::Exams);
        let mut default_calls = 0;
        run_registry(&mut registry, &mut state, Screen::Exams, &mut default_calls);

        assert_eq!(default_calls, 0, "the custom body claims Exams");
        assert_eq!(state.screen(), &Screen::Exams);
    }

    #[cfg(feature = "custom-ui")]
    #[test]
    fn custom_ui_declines_non_overridden_screens() {
        let mut registry = OverrideRegistry::new();
        apprewrite_ui_custom::register(&mut registry);

        let mut state = fresh_state("fallback");
        state.set_screen_fixture(Screen::Timetable);
        let mut default_calls = 0;
        run_registry(
            &mut registry,
            &mut state,
            Screen::Timetable,
            &mut default_calls,
        );

        assert_eq!(default_calls, 1, "default body runs for a declined route");
        assert_eq!(state.screen(), &Screen::Timetable);
    }
}
