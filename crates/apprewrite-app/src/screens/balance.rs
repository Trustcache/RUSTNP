//! Outstanding balance summary and the server-provided payment reference.

use egui::Ui;

use crate::widgets::{self, HeaderAction, Icon};
use apprewrite_api::Screen;
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    if widgets::header(ui, "Balance", "Fees and payment", true, false) == HeaderAction::Back {
        state.back();
        return None;
    }
    state.auto_load_balance();
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());

    if state.view().balance_total.is_empty() {
        widgets::empty(ui, &super::empty_hint(&state.view().source, "balance data"));
        ui.add_space(6.0);
    }
    let (total, note, url) = (
        state.view().balance_total.clone(),
        state.view().balance_note.clone(),
        state.view().payment_url.clone(),
    );
    theme::hero_frame()
        .fill(theme::primary_deep())
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(44.0), egui::Sense::hover());
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::same(theme::RADIUS_CONTROL),
                    theme::primary(),
                );
                widgets::paint_icon(
                    ui.painter(),
                    rect.shrink(11.0),
                    Icon::Wallet,
                    theme::accent(),
                    1.8,
                );
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new("TOTAL OUTSTANDING")
                            .font(theme::font_semi(11.5))
                            .color(theme::primary_soft()),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(if total.is_empty() {
                                "—"
                            } else {
                                total.as_str()
                            })
                            .font(theme::font_bold(30.0))
                            .color(egui::Color32::WHITE),
                        )
                        .wrap(),
                    );
                });
            });
            if !note.is_empty() {
                ui.add_space(10.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&note)
                            .font(theme::font_body(12.5))
                            .color(egui::Color32::WHITE),
                    )
                    .wrap(),
                );
            }
        });

    theme::section(ui, "Payment");
    widgets::card(ui, |ui| {
        widgets::card_heading(ui, Icon::Wallet, "Payment link", "Provided by the server");
        ui.add_space(10.0);
        widgets::body(
            ui,
            "This app does not open or process payments. Use the reference below with the school's official payment channel.",
        );
        ui.add_space(6.0);
        if url.is_empty() {
            widgets::caption(ui, "No payment link received.");
        } else {
            widgets::wrapped_text(ui, &url, theme::font_body(12.0), theme::info());
        }
    });
    super::status(ui, state);
    None
}
