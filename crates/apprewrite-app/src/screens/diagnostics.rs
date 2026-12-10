//! Diagnostics: RE facts, local storage, assumptions and the session event log.

use egui::{FontFamily, FontId, RichText, Ui};

use crate::widgets::{self, HeaderAction, Icon};
use apprewrite_api::Screen;
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

const UNVERIFIED: &[&str] = &[
    "Every server response shape (static analysis only; no live calls)",
    "SSO IdP URL and whether a port-specific callback is accepted",
    "Whether SSL pinning is active at runtime (gated by remote config)",
    "BioInfoJson structure and biometric extension behaviour",
    "Push payload schemas and FCM registration",
    "Exact SQLCipher compile options and key migration path",
    "Anonymous CSRF literal differs between RE reports; verify at runtime",
    "Notification paging increments and response ordering",
];

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    if widgets::header(
        ui,
        "Diagnostics",
        "Static RE facts and local state",
        true,
        false,
    ) == HeaderAction::Back
    {
        state.back();
    }
    widgets::error_banner(ui, state.last_error());

    theme::section(ui, "Network safety");
    widgets::card(ui, |ui| {
        widgets::card_heading(
            ui,
            Icon::Info,
            "Typed core path",
            "Live request diagnostics",
        );
        ui.add_space(10.0);
        widgets::labelled(
            ui,
            "Requests attempted",
            &pending_or_done(state).to_string(),
        );
        ui.add_space(8.0);
        if theme::cta(ui, "Check module manifest (network)", false) {
            state.request_module_manifest();
        }
        if let Some(summary) = state.module_manifest_summary() {
            widgets::status(ui, &summary);
        }
    });

    theme::section(ui, "Background refresh");
    widgets::card(ui, |ui| {
        widgets::card_heading(
            ui,
            Icon::Refresh,
            "Automatic session refresh",
            "Headless WebView timing",
        );
        ui.add_space(10.0);
        widgets::labelled(ui, "State", background_refresh_state(state));
        if let Some(source) = state.last_refresh_source() {
            widgets::labelled(ui, "Source", source);
        }
        if let Some(elapsed) = state.background_refresh_elapsed() {
            widgets::labelled(ui, "Elapsed", &format!("{:.1} s", elapsed.as_secs_f32()));
        } else if let Some(last) = state.last_background_refresh() {
            widgets::labelled(
                ui,
                "Last result",
                &format!("{} in {:.1} s", last.label(), last.secs()),
            );
        }
        ui.add_space(8.0);
        if theme::cta(ui, "Simulate background refresh", false) {
            state.simulate_background_refresh();
        }
        widgets::caption(
            ui,
            "Runs the real headless refresh now: clears NPGo cookies, puts back the active account's saved Microsoft sign-in (or clears it if none is saved), then re-adopts the session.",
        );
    });

    theme::section(ui, "Reverse-engineering facts");
    widgets::card(ui, |ui| {
        widgets::card_heading(
            ui,
            Icon::Document,
            "NPGo! 1.02",
            "Shipped artifact and application identity",
        );
        ui.add_space(12.0);
        fact(ui, "Artifact", "NPGo!-1.02.apkm (split APK bundle)");
        fact(
            ui,
            "APKM SHA-256",
            "f10e441c1178a561148512d62a64fe36304f5666a93f8908beef9051e064370a",
        );
        fact(ui, "Port package", "com.apprewrite.npgo");
        fact(
            ui,
            "Displayed data",
            match state.view().source {
                apprewrite_api::view::DataView::Live => "Live server responses",
                apprewrite_api::view::DataView::Empty => "None (no live session)",
            },
        );
        fact(ui, "Version", "1.02 / versionCode 73");
        fact(ui, "Android SDK", "min 28, target/compile 36");
        fact(
            ui,
            "Architecture",
            "Cordova + OutSystems 11 WebView (React)",
        );
        fact(ui, "Host", "osapps.np.edu.sg/NPGo/");
        fact(
            ui,
            "Module version token",
            apprewrite_api::MODULE_VERSION_TOKEN,
        );
        fact(
            ui,
            "Catalogue actions",
            &state.catalogue_count().to_string(),
        );
        fact(ui, "Expected actions (RE)", "94");
    });

    theme::section(ui, "Local store");
    widgets::card(ui, |ui| {
        let storage = state.storage_info();
        widgets::card_heading(
            ui,
            Icon::Lock,
            "Local database",
            "On-device application data",
        );
        ui.add_space(8.0);
        if storage.error.is_some() {
            widgets::pill(
                ui,
                "ERROR",
                theme::danger().gamma_multiply(0.16),
                theme::danger(),
            );
        } else {
            widgets::pill(
                ui,
                "OPEN",
                theme::success().gamma_multiply(0.16),
                theme::success(),
            );
        }
        ui.add_space(10.0);
        fact(ui, "Database", &storage.path);
        fact(ui, "Data directory", &storage.directory);
        if let Some(error) = &storage.error {
            widgets::wrapped_text(ui, error, theme::font_body(12.0), theme::danger());
        }
        ui.add_space(6.0);
        widgets::caption(
            ui,
            "Host tests: $HOME/.local/share/apprewrite/apprewrite.sqlite3 · Mobile: app-private data directory (Android internal / iOS Application Support).",
        );
    });

    theme::section(ui, "Unverified assumptions");
    widgets::card(ui, |ui| {
        for item in UNVERIFIED {
            let width = ui.available_width();
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").color(theme::warning()));
                let text_width = (width - 16.0).max(1.0);
                ui.allocate_ui_with_layout(
                    egui::Vec2::new(text_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(text_width);
                        ui.add(
                            egui::Label::new(
                                RichText::new(*item)
                                    .font(theme::font_body(13.0))
                                    .color(theme::text()),
                            )
                            .wrap(),
                        );
                    },
                );
            });
            ui.add_space(4.0);
        }
    });

    theme::section(ui, "Event log · latest last");
    widgets::card(ui, |ui| {
        let start = state.log().len().saturating_sub(12);
        if start == state.log().len() {
            widgets::caption(ui, "No events recorded.");
        } else {
            for line in &state.log()[start..] {
                widgets::wrapped_text(
                    ui,
                    line,
                    FontId::new(11.5, FontFamily::Monospace),
                    theme::muted(),
                );
                ui.add_space(4.0);
            }
        }
    });
    widgets::status(ui, state.status());
    None
}

fn background_refresh_state(state: &AppState) -> &'static str {
    if state.background_refresh_running() {
        "refreshing…"
    } else if state.is_logged_in() {
        "idle · live session"
    } else {
        "idle"
    }
}

fn fact(ui: &mut Ui, label: &str, value: &str) {
    widgets::caption(ui, label);
    widgets::wrapped_text(ui, value, theme::font_semi(13.0), theme::text_strong());
    ui.add_space(8.0);
}

fn pending_or_done(state: &AppState) -> usize {
    state
        .log()
        .iter()
        .filter(|line| line.starts_with('→'))
        .count()
}
