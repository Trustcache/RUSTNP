//! Attendance check-in by scanned QR token, with a projected-attendance
//! summary and an optional late-remark editor.

use egui::{Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, Ui, Vec2};

use super::dance;
use crate::widgets::{self, HeaderAction};
use apprewrite_api::Screen;
use apprewrite_api::model::{
    ATTENDANCE_CAP_PERCENT, AttendanceRowKind, AttendanceSummary, AttendanceTone, LessonSummary,
    attendance_row_kind,
};
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    take_scan(state);
    let busy = state.waiting_for_scan() || state.attendance_loading();
    let summary = state.attendance_summary().cloned();

    // A loaded result replaces the idle animation until the user leaves the
    // page (navigating away dismisses it in `AppState::navigate`/`back`).
    if let (Some(summary), false) = (&summary, busy) {
        let recorded = state.attendance_recorded_at();
        // Keyed per check-in so a new result always opens at the top instead
        // of inheriting the offset of an earlier, scrolled result.
        let scroll_key = (summary.student_attendance_id.clone(), recorded.to_owned());
        let subtitle = if recorded.is_empty() {
            String::new()
        } else {
            format!("Attendance recorded at {recorded}")
        };
        let title = if attendance_row_kind(summary.status_id, &summary.status)
            == AttendanceRowKind::Attended
        {
            "Checked in"
        } else {
            "Attendance"
        };
        if widgets::header(ui, title, &subtitle, true, false) == HeaderAction::Back {
            state.dismiss_attendance_summary();
            state.back();
            return None;
        }
        super::banner(ui, state);
        widgets::error_banner(ui, state.last_error());
        egui::ScrollArea::vertical()
            .id_salt(("attendance_result", &scroll_key))
            .auto_shrink([false, false])
            .show(ui, |ui| result_page(ui, state, summary));
        remark_modal(ui, state);
        super::status(ui, state);
        return None;
    }

    if widgets::header(ui, "Attendance", "", false, false) == HeaderAction::Back {
        state.back();
        return None;
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    let mood = if busy {
        Mood::Working
    } else if let Some(summary) = &summary {
        Mood::Done(status_accent(summary.status_id, &summary.status))
    } else {
        Mood::Idle
    };
    let caption = if busy {
        "Checking you in…"
    } else if summary.is_none() {
        state.attendance_message()
    } else {
        ""
    };
    let custom = state.splash_gif().cloned();
    let scale = state.splash_scale();
    let image_zoom = state.splash_zoom();
    let (pan_x, pan_y) = state.splash_pan();
    if splash(
        ui,
        mood,
        caption,
        custom.as_ref().map(|bytes| bytes.as_slice()),
        scale,
        image_zoom,
        Vec2::new(pan_x, pan_y),
    ) && mood == Mood::Idle
    {
        launch_scanner(state);
    }
    remark_modal(ui, state);
    super::status(ui, state);
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Mood {
    /// Waiting for a scan: calm sweep and ripples.
    Idle,
    /// A scanned code is being checked in: faster sweep and a spinning arc.
    Working,
    /// A result is showing: the scene settles into the result colour.
    Done(Color32),
}

/// Animated splash filling the free space above the bottom bar, edge to edge
/// past the page margins. Tapping it opens the scanner, the same as the Scan
/// tab. Returns whether it was tapped.
fn splash(
    ui: &mut Ui,
    mood: Mood,
    caption: &str,
    custom: Option<&[u8]>,
    scale: f32,
    image_zoom: f32,
    pan: Vec2,
) -> bool {
    let height = ui.available_height().max(320.0);
    let (slot, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let screen = ui.ctx().content_rect();
    let rect = Rect::from_x_y_ranges(screen.x_range(), slot.y_range());
    let width = rect.width();
    let response = ui.interact(
        rect,
        ui.scope_id().with("attendance_splash"),
        Sense::click(),
    );
    ui.ctx().request_repaint();

    let (accent, speed) = match mood {
        Mood::Idle => (theme::primary(), 1.0),
        Mood::Working => (theme::primary(), 2.4),
        Mood::Done(color) => (color, 0.6),
    };
    let scene = dance::Scene {
        accent,
        working: mood == Mood::Working,
        speed,
        scale,
        image_zoom,
        pan,
        zoom: 1.0,
    };
    dance::remember_stage(ui.ctx(), rect.size());
    let dancer = dance::paint(ui, rect, &scene, custom);

    if !caption.is_empty() {
        let mut painter = ui.painter().clone();
        painter.set_clip_rect(rect);
        let galley = painter.layout(
            caption.to_owned(),
            theme::font_semi(14.0),
            theme::text_strong(),
            (width - 64.0).max(1.0),
        );
        // Keep the caption on screen when a large size or picture zoom pushes
        // the card past the splash area's bottom edge.
        let caption_y = (dancer.bottom() + 22.0)
            .min(rect.bottom() - galley.size().y - 10.0)
            .max(rect.top() + 10.0);
        let pos = egui::pos2(rect.center().x - galley.size().x / 2.0, caption_y);
        let backdrop = Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(12.0, 6.0));
        painter.rect_filled(
            backdrop,
            CornerRadius::same(theme::RADIUS_PILL),
            theme::surface().gamma_multiply(0.9),
        );
        painter.galley(pos, galley, theme::text_strong());
    }

    response.clicked()
}

/// The check-in result, shown in place of the idle splash until the user
/// leaves the page.
fn result_page(ui: &mut Ui, state: &mut AppState, summary: &AttendanceSummary) {
    ui.add_space(8.0);
    success_hero(ui, summary);
    ui.add_space(12.0);
    scanned_lesson(ui, summary);
    ui.add_space(12.0);
    module_attendance(ui, summary);

    if summary.is_late() {
        ui.add_space(10.0);
        section_label(ui, "LATE REMARK");
        if summary.has_remark() {
            widgets::labelled(ui, "Saved", &summary.student_remark);
            ui.add_space(6.0);
        }
        let label = if summary.has_remark() {
            "Edit remark or reason"
        } else {
            "Enter remark or reason"
        };
        if theme::cta(ui, label, false) {
            state.open_attendance_remark();
        }
    }
    ui.add_space(16.0);
}

fn success_hero(ui: &mut Ui, summary: &AttendanceSummary) {
    let accent = status_accent(summary.status_id, &summary.status);
    let present =
        attendance_row_kind(summary.status_id, &summary.status) == AttendanceRowKind::Attended;
    egui::Frame::new()
        .fill(accent.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, accent.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(egui::Margin::symmetric(16, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let width = ui.available_width();
            ui.horizontal_top(|ui| {
                let (circle, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                ui.painter().circle_filled(circle.center(), 28.0, accent);
                if present {
                    paint_check(
                        ui.painter(),
                        circle.shrink(15.0),
                        theme::text_on(accent),
                        2.6,
                    );
                } else {
                    paint_cross(
                        ui.painter(),
                        circle.shrink(18.0),
                        theme::text_on(accent),
                        2.6,
                    );
                }
                let text_width = (width - 56.0 - 16.0).max(1.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(text_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(text_width);
                        ui.add(
                            egui::Label::new(
                                RichText::new(check_in_headline(summary))
                                    .font(theme::font_bold(19.0))
                                    .color(theme::text_strong()),
                            )
                            .wrap(),
                        );
                        let moment = lesson_moment(summary);
                        if !moment.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(moment)
                                        .font(theme::font_body(12.5))
                                        .color(accent),
                                )
                                .wrap(),
                            );
                        }
                    },
                );
            });
        });
}

fn check_in_headline(summary: &AttendanceSummary) -> String {
    if attendance_row_kind(summary.status_id, &summary.status) == AttendanceRowKind::Attended {
        "You’re marked present".to_owned()
    } else if summary.status.trim().is_empty() {
        "Attendance recorded".to_owned()
    } else {
        format!("Attendance: {}", summary.status.trim())
    }
}

fn lesson_moment(summary: &AttendanceSummary) -> String {
    match (summary.date.trim(), summary.start.trim()) {
        ("", "") => String::new(),
        (date, "") => date.to_owned(),
        ("", start) => start.to_owned(),
        (date, start) => format!("{date} · {start}"),
    }
}

fn scanned_lesson(ui: &mut Ui, summary: &AttendanceSummary) {
    widgets::card(ui, |ui| {
        let status = summary.status.trim();
        let row_height = 26.0;
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), row_height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_height(row_height);
                section_label_inline(ui, "SCANNED LESSON");
                if !status.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (fill, foreground) = status_colors(summary.status_id, &summary.status);
                        widgets::pill(ui, status, fill, foreground);
                    });
                }
            },
        );
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                RichText::new(summary.description.trim())
                    .font(theme::font_bold(17.0))
                    .color(theme::text_strong()),
            )
            .wrap(),
        );

        let time = if summary.end.trim().is_empty() {
            summary.start.trim().to_owned()
        } else if summary.start.trim().is_empty() {
            summary.end.trim().to_owned()
        } else {
            format!("{}–{}", summary.start.trim(), summary.end.trim())
        };
        // Date and time share a row; the location gets the full width below
        // so a room code never wraps or runs into its neighbours.
        let pair: Vec<(&str, &str)> = [("Date", summary.date.trim()), ("Time", time.as_str())]
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .collect();
        let location = summary.location.trim();
        if !pair.is_empty() || !location.is_empty() {
            ui.add_space(12.0);
        }
        if !pair.is_empty() {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.columns(pair.len(), |columns| {
                    for (column, (label, value)) in columns.iter_mut().zip(&pair) {
                        lesson_detail(column, label, value);
                    }
                });
            });
        }
        if !location.is_empty() {
            if !pair.is_empty() {
                ui.add_space(10.0);
            }
            lesson_detail(ui, "Location", location);
        }
    });
}

fn lesson_detail(ui: &mut Ui, label: &str, value: &str) {
    widgets::caption(ui, label);
    ui.add_space(2.0);
    ui.add(
        egui::Label::new(
            RichText::new(value)
                .font(theme::font_bold(13.0))
                .color(theme::text_strong()),
        )
        .wrap(),
    );
}

fn module_attendance(ui: &mut Ui, summary: &AttendanceSummary) {
    widgets::card(ui, |ui| {
        section_label_inline(ui, "MODULE ATTENDANCE");
        match summary.lessons {
            Some(lessons) => {
                ui.add_space(10.0);
                let accent = super::attendance_accent(summary.percentage);
                // Side by side while the text column keeps at least ~150 pt;
                // on narrower cards the ring sits above the skip summary.
                if ui.available_width() >= RING_SIZE + 16.0 + 150.0 {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        attendance_ring(ui, summary.percentage, accent);
                        let text_width = ui.available_width().max(1.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(text_width, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(text_width);
                                ui.add_space(16.0);
                                skip_summary(ui, lessons, accent);
                            },
                        );
                    });
                } else {
                    attendance_ring(ui, summary.percentage, accent);
                    ui.add_space(10.0);
                    skip_summary(ui, lessons, accent);
                }
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(10.0);
                stat_row(ui, lessons);
                ui.add_space(10.0);
                widgets::caption(ui, &tone_copy(summary.tone, summary.percentage));
            }
            None => {
                ui.add_space(8.0);
                widgets::body(
                    ui,
                    "No lesson records were returned for this module, so attendance and skips are unknown.",
                );
            }
        }
    });
}

const RING_SIZE: f32 = 104.0;

fn skip_summary(ui: &mut Ui, lessons: LessonSummary, accent: Color32) {
    ui.add(
        egui::Label::new(
            RichText::new(skip_label(lessons))
                .font(theme::font_bold(18.0))
                .color(theme::text_strong()),
        )
        .wrap(),
    );
    ui.add_space(8.0);
    skip_bar(ui, lessons, accent);
    ui.add_space(6.0);
    widgets::caption(ui, &projection_caption(lessons));
}

fn attendance_ring(ui: &mut Ui, percentage: f64, accent: Color32) {
    let size = RING_SIZE;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let centre = rect.center();
    let radius = 42.0;
    let stroke = 9.0;
    let fraction = (percentage / 100.0).clamp(0.0, 1.0) as f32;
    let start = -std::f32::consts::FRAC_PI_2;
    ui.painter().circle_stroke(
        centre,
        radius,
        Stroke::new(stroke, theme::primary_tint_deep()),
    );
    if fraction > 0.0 {
        let segments = ((fraction * 96.0).ceil() as usize).max(2);
        let points: Vec<egui::Pos2> = (0..=segments)
            .map(|index| {
                let angle =
                    start + std::f32::consts::TAU * fraction * index as f32 / segments as f32;
                centre + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        ui.painter()
            .add(egui::Shape::line(points, Stroke::new(stroke, accent)));
    }
    ui.painter().text(
        centre,
        egui::Align2::CENTER_CENTER,
        format!("{percentage:.0}%"),
        theme::font_bold(23.0),
        accent,
    );
}

/// One pill per lesson in the module's skip allowance: spent skips first in a
/// dim red, then the remaining green skips, then a neutral track for any
/// allowance that no unmarked lesson can still spend.
fn skip_bar(ui: &mut Ui, lessons: LessonSummary, accent: Color32) {
    const MAX_SEGMENTS: usize = 12;
    let width = ui.available_width();
    let height = 8.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same(4);
    let used = lessons.skips_used();
    let remaining = lessons.skips;
    let total = (used + remaining)
        .max(lessons.skip_allowance())
        .min(MAX_SEGMENTS);
    if total == 0 {
        painter.rect_filled(rect, radius, theme::primary_tint_deep());
        return;
    }
    let used_drawn = used.min(total);
    let remaining_drawn = remaining.min(total - used_drawn);
    let used_color = theme::danger().gamma_multiply(0.55);
    let gap = 5.0;
    let segment = ((width - gap * (total - 1) as f32) / total as f32).max(2.0);
    for index in 0..total {
        let left = rect.left() + index as f32 * (segment + gap);
        let seg = Rect::from_min_size(egui::pos2(left, rect.top()), Vec2::new(segment, height));
        let color = if index < used_drawn {
            used_color
        } else if index < used_drawn + remaining_drawn {
            accent
        } else {
            theme::primary_tint_deep()
        };
        painter.rect_filled(seg, radius, color);
    }
}

/// Three equal columns, number above label, centred, with hairline dividers
/// in the 16 pt gutters.
fn stat_row(ui: &mut Ui, lessons: LessonSummary) {
    const GUTTER: f32 = 16.0;
    let stats = [
        (lessons.attended, "Attended"),
        (lessons.absent, "Absent"),
        (lessons.unmarked, "Unmarked"),
    ];
    // Column edges come from the arithmetic, not from the content bounds: a
    // centred label is narrower than its column, so `min_rect` would put the
    // divider through the middle of the number.
    let origin = ui.cursor().min;
    let column_width = ((ui.available_width() - GUTTER * 2.0) / 3.0).max(1.0);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = GUTTER;
        ui.columns(stats.len(), |columns| {
            for (column, (value, label)) in columns.iter_mut().zip(stats) {
                column.vertical_centered(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(value.to_string())
                                .font(theme::font_bold(20.0))
                                .color(theme::text_strong()),
                        )
                        .wrap(),
                    );
                    widgets::caption(ui, label);
                });
            }
        });
        let top = origin.y + 4.0;
        let bottom = (ui.min_rect().bottom() - 4.0).max(top);
        for index in 1..stats.len() {
            let x = origin.x + column_width * index as f32 + GUTTER * (index as f32 - 0.5);
            ui.painter()
                .vline(x, top..=bottom, Stroke::new(1.0, theme::divider()));
        }
    });
}

fn section_label(ui: &mut Ui, label: &str) {
    ui.add_space(4.0);
    section_label_inline(ui, label);
    ui.add_space(6.0);
}

fn section_label_inline(ui: &mut Ui, label: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(label)
                .font(theme::font_bold(11.5))
                .color(theme::muted()),
        )
        .wrap(),
    );
}

fn paint_check(painter: &egui::Painter, rect: Rect, color: Color32, width: f32) {
    let p = |x: f32, y: f32| {
        egui::pos2(
            rect.left() + x * rect.width(),
            rect.top() + y * rect.height(),
        )
    };
    painter.add(egui::Shape::line(
        vec![p(0.10, 0.55), p(0.40, 0.82), p(0.90, 0.18)],
        Stroke::new(width, color),
    ));
}

fn skip_label(lessons: LessonSummary) -> String {
    let used = lessons.skips_used();
    let allowance = lessons.skip_allowance().max(used);
    let noun = if allowance == 1 { "skip" } else { "skips" };
    format!(
        "{used} of {allowance} {noun} used · {} remaining",
        lessons.skips
    )
}

fn projection_caption(lessons: LessonSummary) -> String {
    if lessons.unmarked == 0 {
        return "No upcoming lessons to skip.".to_owned();
    }
    if lessons.skips == 0 {
        return "No skips available at the 70% cap.".to_owned();
    }
    // `projected_percent` is the final attendance if every remaining unmarked
    // lesson is skipped instead of attended.
    let projected = lessons.projected_percent();
    if lessons.skips == 1 {
        format!("If you skip the last remaining lesson: {projected:.0}% final attendance")
    } else {
        format!(
            "If you skip all {} remaining lessons: {projected:.0}% final attendance",
            lessons.skips
        )
    }
}

fn tone_copy(tone: AttendanceTone, percentage: f64) -> String {
    match tone {
        AttendanceTone::Green => "On track — you have room to skip.".to_owned(),
        AttendanceTone::Yellow if percentage <= ATTENDANCE_CAP_PERCENT => {
            "At the 70% cap — one more miss can cap the grade.".to_owned()
        }
        AttendanceTone::Yellow => "No skips left — stay above 70%.".to_owned(),
        AttendanceTone::Red => "Below 70% — grade capped.".to_owned(),
        AttendanceTone::Unknown => {
            "Attendance cannot be projected without lesson records.".to_owned()
        }
    }
}

fn status_colors(status_id: i64, label: &str) -> (Color32, Color32) {
    let accent = status_accent(status_id, label);
    (accent.gamma_multiply(0.16), accent)
}

/// Present is green, late is amber, absent is red.
fn status_accent(status_id: i64, label: &str) -> Color32 {
    match attendance_row_kind(status_id, label) {
        AttendanceRowKind::Attended => theme::success(),
        AttendanceRowKind::Absent if status_id == apprewrite_api::ATTENDANCE_ABSENT_LATE => {
            theme::warning()
        }
        AttendanceRowKind::Absent if label.trim().eq_ignore_ascii_case("late") => theme::warning(),
        AttendanceRowKind::Absent => theme::danger(),
        AttendanceRowKind::Unmarked => theme::muted(),
    }
}

fn paint_cross(painter: &egui::Painter, rect: Rect, color: Color32, width: f32) {
    let stroke = Stroke::new(width, color);
    painter.line_segment([rect.left_top(), rect.right_bottom()], stroke);
    painter.line_segment([rect.right_top(), rect.left_bottom()], stroke);
}

fn remark_modal(ui: &mut Ui, state: &mut AppState) {
    if !state.attendance_remark_open() {
        return;
    }
    let Some(summary) = state.attendance_summary().cloned() else {
        state.close_attendance_remark();
        return;
    };
    let mut submit = false;
    let mut cancel = false;
    let ((), dismiss) = widgets::modal(
        ui.ctx(),
        ("attendance-remark", summary.student_attendance_id.clone()),
        |ui| {
            widgets::title(ui, "Remark or reason");
            widgets::caption(
                ui,
                "Explain why you were late. This is sent with your attendance record.",
            );
            ui.add_space(6.0);
            ui.add(
                egui::TextEdit::multiline(state.attendance_remark_draft_mut())
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text("Reason for the late check-in"),
            );
            ui.add_space(10.0);
            if theme::cta(ui, "Submit", true) {
                ui.ctx().memory_mut(|memory| memory.stop_text_input());
                submit = true;
            }
            ui.add_space(6.0);
            if theme::ghost(ui, "Cancel") {
                cancel = true;
            }
        },
    );
    if submit {
        state.submit_attendance_remark();
    } else if cancel || dismiss {
        state.close_attendance_remark();
    }
}

/// Pick up a QR text from the native scanner. Runs every frame; the platform
/// slot is take-once, so a decoded code is submitted exactly once.
pub(super) fn take_scan(state: &mut AppState) {
    state.poll_attendance_scan();
}

/// Start the camera scanner from either the Attendance screen or the
/// Timetable class-details sheet.
pub(super) fn launch_scanner(state: &mut AppState) {
    state.start_attendance_scan();
}

#[cfg(test)]
mod tests {
    use super::*;
    use apprewrite_api::model::lesson_summary;

    #[test]
    fn skip_copy_shows_used_and_remaining_from_the_allowance() {
        // 6 attended + 1 absent + 8 unmarked = 15 rows, four-skip allowance:
        // one absence has already spent a skip, three are left.
        let lessons = lesson_summary(6, 1, 8).unwrap();
        assert_eq!(skip_label(lessons), "1 of 4 skips used · 3 remaining");
        assert_eq!(
            projection_caption(lessons),
            "If you skip all 3 remaining lessons: 73% final attendance"
        );
    }

    #[test]
    fn skip_copy_handles_the_last_skip_and_no_upcoming_lessons() {
        let last = lesson_summary(13, 1, 1).unwrap();
        assert_eq!(skip_label(last), "1 of 4 skips used · 1 remaining");
        assert_eq!(
            projection_caption(last),
            "If you skip the last remaining lesson: 87% final attendance"
        );

        let finished = lesson_summary(15, 0, 0).unwrap();
        assert_eq!(projection_caption(finished), "No upcoming lessons to skip.");
    }
}
