//! Student eCard with the live profile, cached barcode and biometric setting.

use egui::Ui;

use crate::widgets::{self, Icon};
use apprewrite_api::Screen;
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

pub fn ui(
    ui: &mut Ui,
    state: &mut AppState,
    barcode: &mut widgets::BarcodeCache,
) -> Option<Screen> {
    state.ensure_card();
    widgets::header(ui, "eCard", "Your student card", false, false);
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    if state.view().student.name.is_empty() {
        widgets::empty(
            ui,
            &super::empty_hint(&state.view().source, "student card data"),
        );
        ui.add_space(6.0);
    }

    student_card(ui, state);

    if barcode.has_image() {
        theme::section(ui, "Student barcode");
        widgets::barcode_card(ui, barcode, false, "");
        ui.add_space(4.0);
    }

    let photo = if state.view().card_has_photo {
        "received"
    } else {
        "not received"
    };
    let barcode_status = if state.view().card_has_barcode {
        "received"
    } else {
        "not received"
    };
    let bytes_note = if state.is_live() {
        format!("Photo bytes {photo}; barcode {barcode_status}.")
    } else {
        "Sign in to load your student card.".to_owned()
    };
    widgets::caption(ui, &bytes_note);

    theme::section(ui, "Security");
    widgets::card(ui, |ui| {
        widgets::card_heading(
            ui,
            Icon::Lock,
            "Biometric sign-in",
            "Protect access to your student card",
        );
        ui.add_space(10.0);
        let mut enabled = state.biometrics_enabled();
        if ui
            .checkbox(&mut enabled, "Enable biometric sign-in")
            .changed()
        {
            state.set_biometrics_draft(enabled);
        }
        ui.add_space(6.0);
        if theme::cta(ui, "Apply biometric setting", false) {
            let enable = state.biometrics_enabled();
            state.set_biometrics_enabled(enable);
        }
    });
    super::status(ui, state);
    None
}

fn student_card(ui: &mut Ui, state: &AppState) {
    let student = state.view().student.clone();
    let (rect, _) = ui.allocate_exact_size(
        egui::Vec2::new(ui.available_width(), 236.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(theme::RADIUS_HERO),
        theme::primary(),
    );
    painter.rect_filled(
        rect.shrink(10.0),
        egui::CornerRadius::same(theme::RADIUS_CARD),
        theme::primary_deep(),
    );
    painter.rect_filled(
        egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(18.0, 14.0),
            egui::vec2(42.0, 3.0),
        ),
        egui::CornerRadius::same(2),
        theme::accent(),
    );

    let initials: String = student
        .name
        .split_whitespace()
        .take(2)
        .filter_map(|part| part.chars().next())
        .collect();
    let photo =
        egui::Rect::from_min_size(rect.min + egui::vec2(22.0, 32.0), egui::vec2(78.0, 96.0));
    painter.rect_filled(
        photo,
        egui::CornerRadius::same(theme::RADIUS_CONTROL),
        theme::primary_soft(),
    );
    painter.text(
        photo.center(),
        egui::Align2::CENTER_CENTER,
        if initials.is_empty() {
            "NP".to_owned()
        } else {
            initials
        },
        theme::font_bold(26.0),
        theme::primary_deep(),
    );

    let text_x = rect.min.x + 118.0;
    let text_width = (rect.right() - text_x - 18.0).max(40.0);
    let name = if student.name.is_empty() {
        "Student card"
    } else {
        &student.name
    };
    let name_galley = widgets::single_line(
        &painter,
        name,
        theme::font_bold(20.0),
        egui::Color32::WHITE,
        text_width,
    );
    painter.galley(
        egui::pos2(text_x, rect.min.y + 34.0),
        name_galley,
        egui::Color32::WHITE,
    );
    if !student.number.is_empty() {
        let number_galley = widgets::single_line(
            &painter,
            format!("Student no. {}", student.number),
            theme::font_body(12.5),
            egui::Color32::WHITE,
            text_width,
        );
        painter.galley(
            egui::pos2(text_x, rect.min.y + 66.0),
            number_galley,
            egui::Color32::WHITE,
        );
    }
    if !student.course.is_empty() {
        let course_galley = widgets::single_line(
            &painter,
            student.course.clone(),
            theme::font_body(11.5),
            egui::Color32::WHITE,
            text_width,
        );
        painter.galley(
            egui::pos2(text_x, rect.min.y + 90.0),
            course_galley,
            egui::Color32::WHITE,
        );
    }
    if !student.school.is_empty() {
        let school_galley = widgets::single_line(
            &painter,
            student.school.clone(),
            theme::font_body(11.5),
            egui::Color32::WHITE,
            text_width,
        );
        painter.galley(
            egui::pos2(text_x, rect.min.y + 114.0),
            school_galley,
            egui::Color32::WHITE,
        );
    }

    painter.text(
        rect.left_bottom() + egui::vec2(22.0, -28.0),
        egui::Align2::LEFT_BOTTOM,
        "NGEE ANN POLYTECHNIC",
        theme::font_semi(10.5),
        theme::primary_soft(),
    );
}
