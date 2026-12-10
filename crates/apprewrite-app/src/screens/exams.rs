//! Exam results: semester summary, GPA metrics and module grades.

use egui::Ui;

use crate::loaders;
use crate::widgets::{self, HeaderAction, Icon};
use apprewrite_api::Screen;
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    if widgets::header(ui, "Exam results", "GPA and module grades", true, false)
        == HeaderAction::Back
    {
        state.back();
        return None;
    }
    state.auto_load_exams();
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());

    let loading = state.exams_loading();
    let terminal = loaders::Terminal::track(ui, loading, || {
        let exam = &state.view().exam;
        (
            exam.modules.is_empty() && state.last_error().is_some(),
            exam.modules.len(),
            exam.curr_gpa.clone(),
        )
    });
    if let Some(terminal) = &terminal {
        terminal.show(ui);
    }
    if loading {
        exams_skeleton(ui);
        super::status(ui, state);
        return None;
    }

    let result = state.view().exam.clone();
    widgets::card(ui, |ui| {
        widgets::card_heading(
            ui,
            Icon::Document,
            if result.career.is_empty() {
                "Exam results"
            } else {
                &result.career
            },
            &result.semester,
        );
        ui.add_space(12.0);
        if !result.program.is_empty() {
            widgets::labelled(ui, "Programme", &result.program);
        }
        if !result.exam_date.is_empty() {
            widgets::labelled(ui, "Exam period", &result.exam_date);
        }
        if !result.credits.is_empty() {
            widgets::labelled(ui, "Credits", &result.credits);
        }
    });
    ui.add_space(10.0);

    ui.columns(3, |cols| {
        widgets::metric(
            &mut cols[0],
            "Current GPA",
            value_or_dash(&result.curr_gpa),
            theme::primary_text(),
        );
        widgets::metric(
            &mut cols[1],
            "Cumulative GPA",
            value_or_dash(&result.cum_gpa),
            theme::info(),
        );
        widgets::metric(
            &mut cols[2],
            "Graduating GPA",
            value_or_dash(&result.grad_gpa),
            theme::success(),
        );
    });

    theme::section(ui, "Module results");
    if result.modules.is_empty() {
        widgets::empty(ui, &super::empty_hint(&state.view().source, "exam results"));
    } else {
        for module in &result.modules {
            widgets::card(ui, |ui| {
                let width = ui.available_width();
                ui.horizontal_top(|ui| {
                    // The 64pt pill slot plus item spacing keeps the card
                    // content-height; the slot also stops right_to_left from
                    // expanding to the remaining vertical space.
                    let text_width = (width - 64.0 - ui.spacing().item_spacing.x).max(1.0);
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(text_width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            // Take the full text column so the grade slot starts
                            // at a fixed x in every row; a short module name would
                            // otherwise drag the pill left.
                            ui.set_min_width(text_width);
                            ui.set_max_width(text_width);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&module.name)
                                        .font(theme::font_semi(14.5))
                                        .color(theme::text_strong()),
                                )
                                .wrap(),
                            );
                            if !module.code.is_empty() {
                                widgets::caption(ui, &module.code);
                            }
                            if !module.credits.is_empty() {
                                widgets::caption(ui, &format!("{} credits", module.credits));
                            }
                        },
                    );
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(64.0, 26.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            widgets::pill(
                                ui,
                                value_or_dash(&module.grade),
                                theme::primary_tint(),
                                theme::primary_text(),
                            );
                        },
                    );
                });
            });
            ui.add_space(8.0);
        }
    }
    super::status(ui, state);
    None
}

fn exams_skeleton(ui: &mut Ui) {
    let sweep = loaders::BrailleSweep::track(ui, "exams");
    loaders::braille_card(ui, &[0.62, 0.38, 0.0, 0.8, 0.55], &sweep, 0);
    ui.add_space(10.0);
    ui.columns(3, |cols| {
        loaders::braille_metric(&mut cols[0], theme::primary_text(), &sweep, 1);
        loaders::braille_metric(&mut cols[1], theme::info(), &sweep, 1);
        loaders::braille_metric(&mut cols[2], theme::success(), &sweep, 1);
    });
    theme::section(ui, "Module results");
    for (index, widths) in [[0.7, 0.3], [0.55, 0.25], [0.66, 0.3], [0.5, 0.22]]
        .into_iter()
        .enumerate()
    {
        loaders::braille_card(ui, &widths, &sweep, index + 2);
        ui.add_space(8.0);
    }
}

fn value_or_dash(value: &str) -> &str {
    if value.trim().is_empty() {
        "—"
    } else {
        value
    }
}
