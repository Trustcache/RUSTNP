//! More / profile: links, diagnostics and sign out.

use egui::{Align, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};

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
    more_header(ui);
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());

    profile_card(ui, state);
    if barcode.has_image() && state.show_barcode_more() {
        ui.add_space(10.0);
        widgets::barcode_card(ui, barcode, false, "Student barcode");
    }

    section_label(ui, "FEATURES");
    let unread = super::unread_count(state);
    let mut next = None;
    if feature_row(
        ui,
        Icon::Bell,
        "Notifications",
        "Notices and quick polls",
        unread,
    ) {
        next = Some(Screen::Notifications);
    }
    ui.add_space(10.0);
    if feature_row(
        ui,
        Icon::Document,
        "Exam results",
        "GPA and module grades",
        0,
    ) {
        next = Some(Screen::Exams);
    }
    ui.add_space(10.0);
    if feature_row(
        ui,
        Icon::Wallet,
        "Outstanding balance",
        "Fees and payment",
        0,
    ) {
        next = Some(Screen::Balance);
    }
    ui.add_space(10.0);
    if feature_row(
        ui,
        Icon::Gear,
        "Settings",
        "Appearance, sign-in, diagnostics",
        0,
    ) {
        next = Some(Screen::Settings);
    }
    ui.add_space(10.0);
    if feature_row(
        ui,
        Icon::Info,
        "Diagnostics & RE facts",
        "Network safety, local store, event log",
        0,
    ) {
        next = Some(Screen::Diagnostics);
    }

    section_label(ui, "EXPERIMENTAL");
    if feature_row(
        ui,
        Icon::Document,
        "Medical certificates",
        "View or submit a medical certificate",
        0,
    ) {
        next = Some(Screen::McList);
    }

    ui.add_space(14.0);
    section_label(ui, "SESSION");
    widgets::card(ui, |ui| {
        if theme::cta(ui, "Sign out", false) {
            state.logout();
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "Signing out clears local state and, for a live session, also requests \
                 server session teardown. Local sign-out always succeeds, even if the \
                 network request fails.",
            )
            .size(11.5)
            .color(theme::muted()),
        );
    });
    super::status(ui, state);
    next
}

fn more_header(ui: &mut Ui) {
    ui.add(
        egui::Label::new(
            RichText::new("More")
                .font(theme::font_bold(30.0))
                .color(theme::text_strong()),
        )
        .wrap(),
    );
    ui.add_space(2.0);
    ui.add(
        egui::Label::new(
            RichText::new("Profile and features")
                .font(theme::font_body(13.0))
                .color(theme::muted()),
        )
        .wrap(),
    );
    ui.add_space(16.0);
}

fn section_label(ui: &mut Ui, label: &str) {
    ui.add_space(10.0);
    ui.add(
        egui::Label::new(
            RichText::new(label)
                .font(theme::font_bold(12.0))
                .color(theme::muted()),
        )
        .wrap(),
    );
    ui.add_space(8.0);
}

fn profile_card(ui: &mut Ui, state: &AppState) {
    widgets::card(ui, |ui| {
        let name = state.display_name();
        ui.horizontal_top(|ui| {
            let (avatar, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
            ui.painter()
                .circle_filled(avatar.center(), 32.0, theme::primary());
            if let Some(initials) = name.and_then(initials) {
                let galley = ui.painter().layout_no_wrap(
                    initials,
                    theme::font_bold(22.0),
                    theme::on_primary(),
                );
                ui.painter().galley(
                    avatar.center() - galley.size() / 2.0,
                    galley,
                    theme::on_primary(),
                );
            } else {
                widgets::paint_icon(
                    ui.painter(),
                    avatar.shrink(18.0),
                    Icon::Person,
                    theme::on_primary(),
                    2.0,
                );
            }

            let text_width = (ui.available_width() - 14.0).max(1.0);
            ui.allocate_ui_with_layout(
                Vec2::new(text_width, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_width(text_width);
                    match name {
                        Some(name) => {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(name)
                                        .font(theme::font_bold(18.0))
                                        .color(theme::text_strong()),
                                )
                                .wrap(),
                            );
                        }
                        None => {
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Profile not loaded")
                                        .font(theme::font_bold(18.0))
                                        .color(theme::text_strong()),
                                )
                                .wrap(),
                            );
                            widgets::caption(
                                ui,
                                if state.is_live() {
                                    "Student profile is not loaded."
                                } else {
                                    "Sign in to load your student profile."
                                },
                            );
                        }
                    }
                    let student = &state.view().student;
                    if !student.number.trim().is_empty() {
                        profile_detail(ui, &format!("Student no. {}", student.number.trim()));
                    }
                    if !student.course.trim().is_empty() {
                        profile_detail(ui, student.course.trim());
                    }
                    if !student.school.trim().is_empty() {
                        profile_detail(ui, student.school.trim());
                    }
                },
            );
        });
    });
}

fn profile_detail(ui: &mut Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font_body(12.5))
                .color(theme::muted()),
        )
        .wrap(),
    );
}

fn feature_row(
    ui: &mut Ui,
    icon_kind: Icon,
    title_text: &str,
    subtitle: &str,
    badge: usize,
) -> bool {
    let width = ui.available_width();
    let text_x = 16.0 + 44.0 + 14.0;
    let badge_width = if badge > 0 { 34.0 } else { 0.0 };
    let text_width = (width - text_x - 40.0 - badge_width).max(40.0);
    let title = widgets::single_line(
        ui.painter(),
        title_text,
        theme::font_bold(15.0),
        theme::text_strong(),
        text_width,
    );
    let subtitle = widgets::wrapped_words(
        ui.painter(),
        subtitle,
        theme::font_body(12.0),
        theme::muted(),
        text_width,
    );
    let content_height = title.size().y + 2.0 + subtitle.size().y;
    let height = (content_height + 24.0).max(72.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let fill = if response.hovered() {
        theme::surface_alt()
    } else {
        theme::surface()
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_CARD), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CARD),
        Stroke::new(1.0, theme::divider()),
        StrokeKind::Inside,
    );

    let icon_rect = Rect::from_center_size(
        egui::pos2(rect.left() + 16.0 + 22.0, rect.center().y),
        Vec2::splat(44.0),
    );
    ui.painter()
        .rect_filled(icon_rect, CornerRadius::same(14), theme::primary_tint());
    widgets::paint_icon(
        ui.painter(),
        icon_rect.shrink(11.0),
        icon_kind,
        theme::primary_text(),
        1.8,
    );

    let text_left = rect.left() + text_x;
    let text_top = rect.center().y - content_height / 2.0;
    ui.painter()
        .galley(egui::pos2(text_left, text_top), title, theme::text_strong());
    ui.painter().galley(
        egui::pos2(text_left, text_top + content_height - subtitle.size().y),
        subtitle,
        theme::muted(),
    );

    if badge > 0 {
        let label = if badge > 9 {
            "9+".to_owned()
        } else {
            badge.to_string()
        };
        let galley =
            ui.painter()
                .layout_no_wrap(label, theme::font_semi(10.0), theme::on_primary());
        let center = egui::pos2(rect.right() - 43.0, rect.center().y);
        let radius = (galley.size().x / 2.0 + 5.0).max(8.0);
        ui.painter().circle_filled(center, radius, theme::danger());
        ui.painter()
            .galley(center - galley.size() / 2.0, galley, theme::on_primary());
    }
    widgets::paint_icon(
        ui.painter(),
        Rect::from_center_size(
            egui::pos2(rect.right() - 16.0, rect.center().y),
            Vec2::splat(18.0),
        ),
        Icon::ChevronRight,
        theme::muted(),
        1.8,
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn initials(name: &str) -> Option<String> {
    let value: String = name
        .split_whitespace()
        .take(2)
        .filter_map(|part| part.chars().next())
        .collect();
    (!value.is_empty()).then(|| value.to_uppercase())
}
