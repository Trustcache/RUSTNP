//! Login: brand entry point, Microsoft sign-in, callback paste and import.

use egui::{CornerRadius, RichText, Sense, Vec2};

use crate::widgets::{self, Icon};
use apprewrite_api::Screen;
use apprewrite_api::model::WebViewRendering;
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

pub fn ui(ui: &mut egui::Ui, state: &mut AppState) -> Option<Screen> {
    let mut next = None;

    brand_hero(ui, state);
    ui.add_space(14.0);

    sign_in_card(ui, state);
    ui.add_space(10.0);

    fallback_card(ui, state);
    ui.add_space(10.0);

    widgets::error_banner(ui, state.last_error());
    widgets::status(ui, &state.login_form().message);
    widgets::status(ui, state.status());

    ui.add_space(10.0);
    if theme::cta(ui, "Diagnostics & RE facts", false) {
        next = Some(Screen::Diagnostics);
    }
    next
}

fn brand_hero(ui: &mut egui::Ui, state: &AppState) {
    theme::hero_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.add(
                egui::Image::new(egui::include_image!("../../assets/npgo_logo.png"))
                    .fit_to_exact_size(Vec2::splat(62.0))
                    .corner_radius(CornerRadius::same(16)),
            );
            let text_width = (ui.available_width() - 8.0).max(1.0);
            ui.allocate_ui_with_layout(
                Vec2::new(text_width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(text_width);
                    ui.add(
                        egui::Label::new(
                            RichText::new("NPGo Rust")
                                .font(theme::font_bold(28.0))
                                .color(theme::on_primary()),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new("Ngee Ann Polytechnic")
                                .font(theme::font_body(12.5))
                                .color(theme::on_primary()),
                        )
                        .wrap(),
                    );
                },
            );
        });
        ui.add_space(14.0);
        ui.add(
            egui::Label::new(
                RichText::new(if state.is_logged_in() {
                    "Everything you need for campus, in one place."
                } else {
                    "Sign in to see your timetable, modules, results and reminders."
                })
                .font(theme::font_body(13.0))
                .color(theme::on_primary()),
            )
            .wrap(),
        );
        ui.add_space(10.0);
        let galley = ui.painter().layout_no_wrap(
            "NATIVE RUST CLIENT".to_owned(),
            theme::font_semi(9.5),
            theme::accent_text(),
        );
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(galley.size().x + 18.0, 23.0), Sense::hover());
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_PILL),
            theme::accent().gamma_multiply(0.92),
        );
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            theme::accent_text(),
        );
    });
}

fn sign_in_card(ui: &mut egui::Ui, state: &mut AppState) {
    widgets::card(ui, |ui| {
        section_heading(
            ui,
            Icon::Person,
            "Microsoft sign-in",
            "Ngee Ann Polytechnic account",
        );
        ui.add_space(8.0);

        if theme::cta(ui, "Sign in with Microsoft", true) && !state.sso_pending() {
            state.open_web_login();
        }

        ui.add_space(12.0);
        field_label(ui, "Sign-in window rendering");
        ui.add_space(4.0);
        let labels: Vec<&str> = WebViewRendering::ALL
            .iter()
            .map(|mode| mode.label())
            .collect();
        if let Some(index) = widgets::segmented(ui, &labels, state.webview_rendering().index()) {
            state.set_webview_rendering(WebViewRendering::from_index(index));
        }
        ui.add_space(4.0);
        widgets::caption(
            ui,
            "Switch modes if the sign-in page stays black or freezes.",
        );

        if state.background_sign_in() {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(18.0));
                ui.label(
                    RichText::new(state.login_form().message.as_str())
                        .font(theme::font_semi(13.5))
                        .color(theme::primary_text()),
                );
            });
        } else if state.sso_pending() {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(theme::surface_alt())
                .corner_radius(CornerRadius::same(theme::RADIUS_CONTROL))
                .inner_margin(egui::Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(18.0));
                        ui.label(
                            RichText::new("Waiting for “Login with email”…")
                                .font(theme::font_semi(13.5))
                                .color(theme::primary_text()),
                        );
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Finish signing in in the window. If it doesn't complete, paste \
                             the callback below.",
                        )
                        .size(12.0)
                        .color(theme::muted()),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut state.login_form_mut().callback_input)
                            .hint_text("Full callback URL or bare code=x&state=y")
                            .desired_width(f32::INFINITY)
                            .min_size(Vec2::new(160.0, theme::TOUCH)),
                    );
                    if theme::cta(ui, "Complete sign-in (manual/verification)", false) {
                        let pasted = state.login_form().callback_input.clone();
                        state.submit_sso_callback(&pasted);
                    }
                });
        }
    });
}

fn fallback_card(ui: &mut egui::Ui, state: &mut AppState) {
    widgets::card(ui, |ui| {
        egui::CollapsingHeader::new(
            RichText::new("Session import (development fallback)")
                .font(theme::font_semi(15.0))
                .color(theme::primary_text()),
        )
        .default_open(false)
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Use a session captured elsewhere when the in-app sign-in cannot \
                     complete. Nothing is sent until you press the import button.",
                )
                .size(11.5)
                .color(theme::muted()),
            );
            ui.add_space(8.0);

            field_label(ui, "Base URL");
            ui.add(
                egui::TextEdit::singleline(state.base_url_mut())
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(160.0, theme::TOUCH)),
            );
            ui.add_space(8.0);

            field_label(ui, "Cookie (nr2Users)");
            let show_cookie = state.login_form().show_cookie;
            let cookie_field = egui::TextEdit::singleline(&mut state.login_form_mut().cookie_input)
                .password(!show_cookie)
                .desired_width(f32::INFINITY)
                .min_size(Vec2::new(160.0, theme::TOUCH));
            ui.add(cookie_field);
            ui.checkbox(&mut state.login_form_mut().show_cookie, "Show cookie");
            ui.add_space(8.0);

            field_label(ui, "CSRF token (optional — derived from cookie)");
            ui.add(
                egui::TextEdit::singleline(&mut state.login_form_mut().csrf_input)
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(160.0, theme::TOUCH)),
            );
            ui.add_space(10.0);

            if theme::cta(ui, "Import session & validate", false) {
                let cookie = state.login_form().cookie_input.clone();
                let csrf = state.login_form().csrf_input.clone();
                state.import_manual_credentials(&cookie, &csrf);
            }
        });
    });
}

fn section_heading(ui: &mut egui::Ui, icon: Icon, title: &str, subtitle: &str) {
    widgets::card_heading(ui, icon, title, subtitle);
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::font_semi(12.0))
            .color(theme::muted()),
    );
}
