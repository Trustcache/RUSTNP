//! Notifications: paged cards, details, acknowledgement and quick polls.

use egui::Ui;

use crate::widgets::{self, HeaderAction, Icon};
use apprewrite_api::Screen;
use apprewrite_api::model::{NotifKind, UiNotification};
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    widgets::header(ui, "Notifications", "Notices and quick polls", false, false);
    state.auto_load_notifications();
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    if state.view().notifications_blocked {
        widgets::notice(
            ui,
            "Notifications are blocked for this student account by the server.",
        );
    }

    let total = state.view().notifications.len();
    if total == 0 {
        widgets::empty(
            ui,
            &super::empty_hint(&state.view().source, "notifications"),
        );
    }
    let shown = state.notification_page_size().min(total);
    let mut open = None;
    for notification in state.view().notifications.iter().take(shown) {
        let acknowledged =
            notification.acknowledged || state.is_notification_acknowledged(notification.id);
        let unread = !notification.opened;
        if widgets::clickable_card(ui, |ui| {
            let width = ui.available_width();
            ui.horizontal_top(|ui| {
                widgets::icon_tile(ui, Icon::Bell, 44.0);
                let text_width = (width - 44.0 - 28.0).max(1.0);
                ui.allocate_ui_with_layout(
                    egui::Vec2::new(text_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(text_width);
                        ui.horizontal_wrapped(|ui| {
                            kind_pill(ui, notification.kind);
                            if unread {
                                widgets::pill(
                                    ui,
                                    "NEW",
                                    theme::primary_tint_deep(),
                                    theme::accent(),
                                );
                            }
                        });
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&notification.title)
                                    .font(theme::font_semi(15.0))
                                    .color(theme::text_strong()),
                            )
                            .wrap(),
                        );
                        widgets::caption(ui, &notification.date);
                    },
                );
                widgets::icon(ui, Icon::ChevronRight, 18.0, theme::muted());
            });
            ui.add_space(8.0);
            widgets::body(ui, &first_line(&notification.body));
            if (notification.mandatory && !acknowledged) || acknowledged || notification.opened {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if notification.mandatory && !acknowledged {
                        widgets::pill(
                            ui,
                            "ACTION REQUIRED",
                            theme::danger().gamma_multiply(0.16),
                            theme::danger(),
                        );
                    }
                    if acknowledged {
                        widgets::pill(
                            ui,
                            "ACKNOWLEDGED",
                            theme::success().gamma_multiply(0.16),
                            theme::success(),
                        );
                    } else if notification.opened {
                        widgets::pill(
                            ui,
                            "OPENED",
                            theme::info().gamma_multiply(0.16),
                            theme::info(),
                        );
                    }
                });
            }
        }) {
            open = Some(notification.id);
        }
        ui.add_space(10.0);
    }
    if shown < total && theme::cta(ui, "Load more", false) {
        state.load_more_notifications(total);
    }
    if let Some(id) = open {
        return Some(Screen::NotificationDetail(id));
    }
    super::status(ui, state);
    None
}

pub fn detail(ui: &mut Ui, state: &mut AppState, id: i64) -> Option<Screen> {
    if widgets::header(ui, "Notification", &format!("Item #{id}"), true, false)
        == HeaderAction::Back
    {
        state.back();
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    let notification: Option<UiNotification> = state
        .view()
        .notifications
        .iter()
        .find(|n| n.id == id)
        .cloned();
    let Some(notification) = notification else {
        widgets::empty(
            ui,
            &super::empty_hint(&state.view().source, "notification detail"),
        );
        return None;
    };
    // The list response already carries the full title/body. Quick polls still
    // need their questions from the dedicated data action.
    if state.is_live() && notification.kind == NotifKind::QuickPoll {
        state.ensure_notification_detail(id);
    }

    let acknowledged = notification.acknowledged || state.is_notification_acknowledged(id);
    widgets::card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            kind_pill(ui, notification.kind);
            if notification.mandatory && !acknowledged {
                widgets::pill(
                    ui,
                    "ACTION REQUIRED",
                    theme::danger().gamma_multiply(0.16),
                    theme::danger(),
                );
            }
            if acknowledged {
                widgets::pill(
                    ui,
                    "ACKNOWLEDGED",
                    theme::success().gamma_multiply(0.16),
                    theme::success(),
                );
            }
        });
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(&notification.title)
                    .font(theme::font_bold(21.0))
                    .color(theme::text_strong()),
            )
            .wrap(),
        );
        widgets::caption(ui, &notification.date);
        ui.add_space(10.0);
        widgets::body(ui, &notification.body);
    });

    if let Some(poll) = &notification.poll {
        theme::section(ui, "Quick poll");
        widgets::card(ui, |ui| {
            for (number, question) in poll.questions.iter().enumerate() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("{}. {}", number + 1, question.question))
                            .font(theme::font_semi(14.0))
                            .color(theme::text_strong()),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                let mut choice = state.poll_choice(id, question.question_id);
                for (index, option) in question.options.iter().enumerate() {
                    ui.radio_value(&mut choice, index, &option.value);
                }
                state.set_poll_choice(id, question.question_id, choice);
                ui.add_space(8.0);
            }
            if theme::cta(ui, "Submit answers", true) {
                state.submit_live_poll(id);
            }
            if state.show_diagnostics() {
                widgets::status(ui, state.poll_status());
            }
        });
    }

    ui.add_space(10.0);
    if theme::cta(ui, "Acknowledge", !notification.mandatory) {
        state.acknowledge_notification(id);
    }
    super::status(ui, state);
    None
}

fn kind_pill(ui: &mut Ui, kind: NotifKind) {
    if kind == NotifKind::QuickPoll {
        widgets::pill(
            ui,
            kind.label(),
            theme::primary_tint_deep(),
            theme::accent_on_tint(),
        );
    } else {
        widgets::pill(
            ui,
            kind.label(),
            theme::primary_tint(),
            theme::primary_text(),
        );
    }
}

fn first_line(body: &str) -> String {
    let line = body.lines().next().unwrap_or("");
    if line.chars().count() > 96 {
        format!("{}…", line.chars().take(96).collect::<String>())
    } else {
        line.to_owned()
    }
}
