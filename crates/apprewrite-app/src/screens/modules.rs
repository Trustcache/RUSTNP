//! Modules list and per-module class attendance.

use chrono::{Duration, Local, NaiveDate, NaiveDateTime};
use egui::{Align, Color32, CornerRadius, Layout, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::loaders;
use crate::widgets::{self, HeaderAction};
use apprewrite_api::Screen;
use apprewrite_api::model::{
    ATTENDANCE_CAP_PERCENT, AttendanceRowKind, ClassKind, LessonSummary, UiAttendanceClass,
    UiClass, UiModule, attendance_row_kind, clock_minutes, is_late_attendance, lesson_summary,
};
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    widgets::header(
        ui,
        "Modules",
        "Enrolled modules and attendance",
        false,
        false,
    );
    ui.add_space(16.0);
    state.auto_load_modules();
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());

    if let Some(term) = &state.view().term_period {
        semester_card(ui, &term.label, &term.grade_cap);
        ui.add_space(8.0);
    }

    let waiting = state.view().modules.is_empty() && state.modules_loading();
    match loaders::hold(ui, "modules", waiting) {
        loaders::Hold::Placeholder => {
            for index in 0..5 {
                loaders::module_row_skeleton(ui, index);
            }
            super::status(ui, state);
            return None;
        }
        loaders::Hold::Content(opacity) => ui.multiply_opacity(opacity),
    }
    if state.view().modules.is_empty() {
        widgets::empty(ui, &super::empty_hint(&state.view().source, "modules"));
    }
    // Opening a module from here replays its ring fill.
    loaders::reset_module_fill(ui);

    let mut open = None;
    for module in &state.view().modules {
        let clicked = widgets::clickable_card(ui, |ui| module_row(ui, module));
        if clicked {
            open = Some(module.id.clone());
        }
        ui.add_space(10.0);
    }
    super::status(ui, state);
    open.map(Screen::ModuleClasses)
}

/// Compact attendance-detail header: a 44pt back tile and the module name at
/// 22pt so a long real module title fits beside the back control on a phone.
fn module_header(ui: &mut Ui, title: &str, subtitle: &str) -> HeaderAction {
    let width = ui.available_width().max(theme::TOUCH);
    let gap = 12.0;
    let text_width = (width - theme::TOUCH - gap).max(1.0);
    let title_galley = widgets::single_line(
        ui.painter(),
        title,
        theme::font_bold(22.0),
        theme::text_strong(),
        text_width,
    );
    let subtitle_galley = (!subtitle.is_empty()).then(|| {
        widgets::single_line(
            ui.painter(),
            subtitle,
            theme::font_body(13.0),
            theme::muted(),
            text_width,
        )
    });
    let text_height = title_galley.size().y
        + subtitle_galley
            .as_ref()
            .map_or(0.0, |galley| 2.0 + galley.size().y);
    let height = text_height.max(theme::TOUCH);
    let (row, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

    let hit = Rect::from_center_size(
        egui::pos2(row.left() + theme::TOUCH / 2.0, row.center().y),
        Vec2::splat(theme::TOUCH),
    );
    let response = ui.interact(hit, ui.scope_id().with("module-back"), Sense::click());
    let visual = Rect::from_center_size(hit.center(), Vec2::splat(44.0));
    ui.painter().rect_filled(
        visual,
        CornerRadius::same(theme::RADIUS_CONTROL),
        if response.hovered() {
            theme::primary_tint()
        } else {
            theme::surface()
        },
    );
    ui.painter().rect_stroke(
        visual,
        CornerRadius::same(theme::RADIUS_CONTROL),
        Stroke::new(1.0, theme::divider()),
        StrokeKind::Inside,
    );
    widgets::paint_icon(
        ui.painter(),
        visual.shrink(11.0),
        widgets::Icon::Back,
        theme::primary_text(),
        1.8,
    );

    let text_x = row.left() + theme::TOUCH + gap;
    let text_y = row.center().y - text_height / 2.0;
    ui.painter().galley(
        egui::pos2(text_x, text_y),
        title_galley,
        theme::text_strong(),
    );
    if let Some(galley) = subtitle_galley {
        ui.painter().galley(
            egui::pos2(text_x, text_y + text_height - galley.size().y),
            galley,
            theme::muted(),
        );
    }
    ui.add_space(14.0);
    if response.on_hover_text("Back").clicked() {
        HeaderAction::Back
    } else {
        HeaderAction::None
    }
}

/// The service's display model contains one semester label with an optional
/// freeze suffix. Split that existing value without synthesising missing dates.
fn semester_card(ui: &mut Ui, label: &str, grade_cap: &str) {
    let value = label.strip_prefix("Semester ").unwrap_or(label);
    let (range, freeze) = value
        .split_once(" · freeze ")
        .map_or((value, ""), |(range, freeze)| (range, freeze));
    widgets::card(ui, |ui| {
        ui.label(
            egui::RichText::new("SEMESTER")
                .font(theme::font_semi(11.5))
                .color(theme::muted()),
        );
        ui.add_space(4.0);
        widgets::title(ui, range);
        if !freeze.is_empty() || !grade_cap.is_empty() {
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if !freeze.is_empty() {
                    widgets::pill(
                        ui,
                        &format!("Freeze {freeze}"),
                        theme::primary_tint(),
                        theme::primary_text(),
                    );
                }
                if !grade_cap.is_empty() {
                    widgets::pill(
                        ui,
                        &format!("Grade cap {grade_cap}"),
                        theme::primary_tint(),
                        theme::primary_text(),
                    );
                }
            });
        }
    });
}

fn module_row(ui: &mut Ui, module: &apprewrite_api::model::UiModule) {
    let width = ui.available_width().max(1.0);
    let text_width = (width - 48.0 - 24.0 - 24.0).max(1.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        attendance_ring(ui, module.attendance_rate);
        ui.allocate_ui_with_layout(
            Vec2::new(text_width, 48.0),
            Layout::top_down(Align::Center),
            |ui| {
                ui.set_max_width(text_width);
                widgets::truncated_text(
                    ui,
                    &module.name,
                    theme::font_semi(15.0),
                    theme::text_strong(),
                );
                widgets::caption(ui, &module.code);
            },
        );
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        widgets::paint_icon(
            ui.painter(),
            rect.shrink(3.0),
            widgets::Icon::ChevronRight,
            theme::muted(),
            1.8,
        );
    });
}

fn attendance_ring(ui: &mut Ui, percentage: f64) {
    let percentage = percentage.clamp(0.0, 100.0);
    let accent = super::attendance_accent(percentage);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
    let centre = rect.center();
    let radius = 21.0;
    let stroke = Stroke::new(4.0, accent);
    ui.painter()
        .circle_stroke(centre, radius, Stroke::new(4.0, theme::primary_tint_deep()));
    let fraction = (percentage / 100.0) as f32;
    if fraction > 0.0 {
        let start = -std::f32::consts::FRAC_PI_2;
        let segments = ((fraction * 64.0).ceil() as usize).max(2);
        let points: Vec<egui::Pos2> = (0..=segments)
            .map(|index| {
                let angle =
                    start + std::f32::consts::TAU * fraction * index as f32 / segments as f32;
                centre + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        ui.painter().add(egui::Shape::line(points, stroke));
        ui.painter().circle_filled(
            centre + egui::vec2(start.cos(), start.sin()) * radius,
            2.0,
            accent,
        );
    }
    ui.painter().text(
        centre,
        egui::Align2::CENTER_CENTER,
        format!("{percentage:.0}%"),
        theme::font_bold(11.5),
        theme::text_strong(),
    );
}

pub fn classes(ui: &mut Ui, state: &mut AppState, module_id: &str) -> Option<Screen> {
    let module = state
        .view()
        .modules
        .iter()
        .find(|m| m.id == module_id)
        .cloned();
    let title = module
        .as_ref()
        .map_or(module_id, |module| module.name.as_str());
    let code = module.as_ref().map_or("", |module| module.code.as_str());
    if module_header(ui, title, code) == HeaderAction::Back {
        state.back();
        return None;
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());

    if state.is_live() {
        state.load_module_attendance(module_id);
    }

    let loaded = state.view().attendance_module == module_id;
    if !loaded && state.is_live() {
        if state.last_error().is_some() {
            widgets::empty(ui, "Attendance records could not be loaded.");
        } else {
            loaders::module_detail_skeleton(ui);
        }
        super::status(ui, state);
        return None;
    }
    if !loaded {
        widgets::empty(
            ui,
            &super::empty_hint(&state.view().source, "class attendance records"),
        );
        super::status(ui, state);
        return None;
    }

    let now = Local::now().naive_local();
    let upcoming = upcoming_for_module(&state.view().classes, module.as_ref(), module_id, now);
    let rows = &state.view().attendance_classes;
    if rows.is_empty() && upcoming.is_empty() {
        widgets::empty(
            ui,
            "No attendance class records were returned for this module.",
        );
        super::status(ui, state);
        return None;
    }

    if !rows.is_empty() {
        let counts = attendance_counts(rows);
        let percentage = state.view().attendance_percent;
        let lessons = lesson_summary(counts.present, counts.absent + counts.late, counts.unmarked);
        let accent = super::attendance_accent(percentage);
        let fill = loaders::module_fill(ui, module_id);

        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                summary_ring(ui, percentage * f64::from(fill), accent);
                summary_text(ui, percentage, lessons, accent);
            });
            ui.add_space(12.0);
            count_tiles(ui, counts, fill);
        });
    }

    // The next lesson is what the student acts on, so it sits above the
    // history rather than after a long list of past records.
    if let Some(next) = upcoming.first() {
        theme::section(ui, "Upcoming");
        upcoming_row(ui, next);
    }

    theme::section(ui, "Class records");
    if rows.is_empty() {
        widgets::empty(ui, "No attendance has been recorded for this module yet.");
    }
    for (index, class) in rows.iter().enumerate() {
        if index > 0 {
            ui.add_space(6.0);
        }
        attendance_row(ui, class);
    }
    super::status(ui, state);
    None
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct AttendanceCounts {
    present: usize,
    absent: usize,
    late: usize,
    unmarked: usize,
}

fn attendance_counts(rows: &[UiAttendanceClass]) -> AttendanceCounts {
    let mut counts = AttendanceCounts::default();
    for row in rows {
        if is_late_attendance(row.status_id, &row.status) {
            counts.late += 1;
            continue;
        }
        match attendance_row_kind(row.status_id, &row.status) {
            AttendanceRowKind::Attended => counts.present += 1,
            AttendanceRowKind::Absent => counts.absent += 1,
            AttendanceRowKind::Unmarked => counts.unmarked += 1,
        }
    }
    counts
}

/// One future scheduled class for the open module. Derived from the loaded
/// timetable against the device clock; no server "upcoming" field exists.
#[derive(Clone, Debug, PartialEq, Eq)]
struct UpcomingClass {
    date: NaiveDate,
    start: String,
    end: String,
}

fn upcoming_for_module(
    classes: &[UiClass],
    module: Option<&UiModule>,
    module_id: &str,
    now: NaiveDateTime,
) -> Vec<UpcomingClass> {
    let mut upcoming = Vec::new();
    for class in classes {
        if matches!(class.kind, ClassKind::CommonTest | ClassKind::Exam)
            || !class_matches_module(class, module, module_id)
        {
            continue;
        }
        let (Some(start_min), Some(end_min)) =
            (clock_minutes(&class.start), clock_minutes(&class.end))
        else {
            continue;
        };
        if end_min <= start_min {
            continue;
        }

        let mut date = class.date;
        if date < now.date() {
            if !class.repeat_weekly {
                continue;
            }
            let days = (now.date() - date).num_days();
            date += Duration::days((days + 6) / 7 * 7);
        }
        let Some(end) = date.and_hms_opt(end_min / 60, end_min % 60, 0) else {
            continue;
        };
        // A class that already ended is not upcoming. A weekly class moves to
        // its next occurrence instead of disappearing.
        if end <= now {
            if !class.repeat_weekly {
                continue;
            }
            date += Duration::days(7);
        }
        upcoming.push(UpcomingClass {
            date,
            start: class.start.clone(),
            end: class.end.clone(),
        });
    }
    upcoming.sort_by_key(|class| (class.date, class.start.clone()));
    upcoming.dedup_by(|a, b| a.date == b.date && a.start == b.start);
    upcoming
}

fn class_matches_module(class: &UiClass, module: Option<&UiModule>, module_id: &str) -> bool {
    let code = module.map(|module| module.code.trim()).unwrap_or_default();
    let class_code = class.module_id.trim();
    if !class_code.is_empty()
        && (class_code == module_id || (!code.is_empty() && class_code == code))
    {
        return true;
    }
    module.is_some_and(|module| {
        !module.name.trim().is_empty()
            && class
                .subject
                .trim()
                .eq_ignore_ascii_case(module.name.trim())
    })
}

fn summary_ring(ui: &mut Ui, percentage: f64, accent: Color32) {
    let percentage = percentage.clamp(0.0, 100.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(76.0), Sense::hover());
    let centre = rect.center();
    let radius = 32.0;
    let stroke = 7.0;
    ui.painter().circle_stroke(
        centre,
        radius,
        Stroke::new(stroke, theme::primary_tint_deep()),
    );
    let fraction = (percentage / 100.0) as f32;
    if fraction > 0.0 {
        let start = -std::f32::consts::FRAC_PI_2;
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
        ui.painter().circle_filled(
            centre + egui::vec2(start.cos(), start.sin()) * radius,
            stroke / 2.0,
            accent,
        );
    }
    ui.painter().text(
        centre,
        egui::Align2::CENTER_CENTER,
        format!("{percentage:.0}%"),
        theme::font_bold(18.0),
        if accent == theme::accent() {
            theme::accent_on_tint()
        } else {
            accent
        },
    );
}

const SKIP_PILL: Vec2 = Vec2::new(16.0, 10.0);
const SKIP_PILL_GAP: f32 = 4.0;
/// Pills beyond this are not drawn; a module never has this many skips.
const SKIP_PILL_MAX: usize = 60;

/// Title plus the skip budget, painted as one block and centred on the ring.
/// The budget is a row of pills after "Skips:": one green pill per lesson that
/// can still be missed before the 70% cap, then one red pill per lesson
/// already missed. The pills are split as evenly as possible over two rows,
/// with the extra pill going to the first row when the count is odd. A short
/// note follows only when there is nothing left to spend or the count is
/// unknown.
fn summary_text(ui: &mut Ui, percentage: f64, lessons: Option<LessonSummary>, accent: Color32) {
    let width = ui.available_width().max(1.0);
    let gap = 6.0;
    let painter = ui.painter().clone();
    let title = painter.layout(
        "Attendance".to_owned(),
        theme::font_semi(18.0),
        theme::text_strong(),
        width,
    );
    let note_colour = if accent == theme::accent() {
        theme::accent_on_tint()
    } else {
        accent
    };
    let note = skip_note(percentage, lessons)
        .map(|note| painter.layout(note.to_owned(), theme::font_body(12.5), note_colour, width));

    let pills = lessons.map(|lessons| {
        let used = lessons.skips_used().min(SKIP_PILL_MAX);
        let left = lessons.skips.min(SKIP_PILL_MAX - used);
        let label = widgets::single_line(
            &painter,
            "Skips:",
            theme::font_semi(13.5),
            theme::muted(),
            width,
        );
        let indent = label.size().x + 8.0;
        let per_row = (((width - indent + SKIP_PILL_GAP) / (SKIP_PILL.x + SKIP_PILL_GAP)).floor()
            as usize)
            .max(1);
        let total = used + left;
        // Two rows normally; more only if the pills would not otherwise fit.
        let rows = if total == 0 {
            1
        } else {
            total.div_ceil(per_row).max(2)
        };
        let pills_height = rows as f32 * SKIP_PILL.y + (rows - 1) as f32 * SKIP_PILL_GAP;
        let height = label.size().y.max(pills_height);
        (label, indent, per_row, used, left, height)
    });

    let height = title.size().y
        + pills.as_ref().map_or(0.0, |pills| gap + pills.5)
        + note.as_ref().map_or(0.0, |note| gap + note.size().y);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let mut y = rect.center().y - height / 2.0;
    let title_height = title.size().y;
    painter.galley(egui::pos2(rect.left(), y), title, theme::text_strong());
    y += title_height;

    if let Some((label, indent, per_row, used, left, row_height)) = pills {
        y += gap;
        let first_row_centre = y + label.size().y / 2.0;
        painter.galley(egui::pos2(rect.left(), y), label, theme::muted());
        let pill_top = first_row_centre - SKIP_PILL.y / 2.0;
        let total = used + left;
        let rows = if total == 0 {
            1
        } else {
            total.div_ceil(per_row).max(2)
        };
        // Split the count evenly, handing the remainder to the first rows so an
        // odd total leaves the extra pill on top.
        let base = total / rows;
        let extra = total % rows;
        let mut row = 0;
        let mut column = 0;
        for index in 0..total {
            let min = egui::pos2(
                rect.left() + indent + column as f32 * (SKIP_PILL.x + SKIP_PILL_GAP),
                pill_top + row as f32 * (SKIP_PILL.y + SKIP_PILL_GAP),
            );
            let colour = if index < left {
                theme::success()
            } else {
                theme::danger()
            };
            painter.rect_filled(
                Rect::from_min_size(min, SKIP_PILL),
                CornerRadius::same(theme::RADIUS_PILL),
                colour,
            );
            column += 1;
            if column == base + usize::from(row < extra) {
                row += 1;
                column = 0;
            }
        }
        y += row_height;
    }

    if let Some(note) = note {
        y += gap;
        painter.galley(egui::pos2(rect.left(), y), note, note_colour);
    }

    response.on_hover_text(miss_budget_label(percentage, lessons));
}

/// The text shown under the pills, only when they cannot tell the story alone.
fn skip_note(percentage: f64, lessons: Option<LessonSummary>) -> Option<&'static str> {
    let Some(lessons) = lessons else {
        return Some("Missable lessons unknown");
    };
    if percentage < ATTENDANCE_CAP_PERCENT {
        Some("Below 70% · grade capped")
    } else if lessons.skips == 0 {
        Some("No skips left before the 70% cap")
    } else {
        None
    }
}

/// How many lessons have been missed and how many more can be missed before
/// attendance drops below the 70% grade cap, from the shared `lesson_summary`
/// skip budget. Used as the hover and screen-reader text for the skip pills.
fn miss_budget_label(percentage: f64, lessons: Option<LessonSummary>) -> String {
    let Some(lessons) = lessons else {
        return "Missable lessons unknown".to_owned();
    };
    if percentage < ATTENDANCE_CAP_PERCENT {
        return "Below 70% · grade capped".to_owned();
    }
    let used = lessons.skips_used();
    let allowance = lessons.skip_allowance().max(used);
    let noun = if allowance == 1 { "skip" } else { "skips" };
    match lessons.skips {
        0 => format!("{used} of {allowance} {noun} used; no more can be missed before the 70% cap"),
        1 => format!("{used} of {allowance} {noun} used; can miss 1 more before the 70% cap"),
        skips => {
            format!("{used} of {allowance} {noun} used; can miss {skips} more before the 70% cap")
        }
    }
}

fn count_tiles(ui: &mut Ui, counts: AttendanceCounts, fill: f32) {
    // Late check-ins count as a miss for the attendance rate, matching the
    // backend rule, so they share the Absent tile. Upcoming lessons are not
    // counted here; they are listed separately above Class records.
    let tiles = [
        ("Present", counts.present, theme::success()),
        ("Absent", counts.absent + counts.late, theme::danger()),
        ("Unmarked", counts.unmarked, theme::muted()),
    ];
    let gap = 8.0;
    let width = ((ui.available_width() - gap * 2.0) / 3.0).max(1.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (label, value, accent) in tiles {
            let shown = (value as f32 * fill).round() as usize;
            count_tile(ui, width, label, shown, accent);
        }
    });
}

fn count_tile(ui: &mut Ui, width: f32, label: &str, value: usize, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 54.0), Sense::hover());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_CONTROL),
        accent.gamma_multiply(0.14),
    );
    let number = widgets::single_line(
        ui.painter(),
        value.to_string(),
        theme::font_bold(17.0),
        accent,
        width - 6.0,
    );
    ui.painter().galley(
        egui::pos2(rect.center().x - number.size().x / 2.0, rect.top() + 8.0),
        number,
        accent,
    );
    let caption = widgets::single_line(
        ui.painter(),
        label,
        theme::font_semi(10.5),
        accent,
        width - 6.0,
    );
    ui.painter().galley(
        egui::pos2(
            rect.center().x - caption.size().x / 2.0,
            rect.bottom() - 9.0 - caption.size().y,
        ),
        caption,
        accent,
    );
}

fn attendance_row(ui: &mut Ui, class: &UiAttendanceClass) {
    let kind = attendance_row_kind(class.status_id, &class.status);
    let late = is_late_attendance(class.status_id, &class.status);
    let accent = if late {
        theme::warning()
    } else {
        match kind {
            AttendanceRowKind::Attended => theme::success(),
            AttendanceRowKind::Absent => theme::danger(),
            AttendanceRowKind::Unmarked => theme::muted(),
        }
    };
    let caption = row_caption(class, kind);
    record_row(
        ui,
        RecordRow {
            badge: RowBadge::Status { kind, late },
            date: class.date,
            start: &class.start,
            end: &class.end,
            caption: caption.as_deref(),
            status: status_text(class, kind),
            pill_fill: accent.gamma_multiply(0.14),
            accent,
        },
    );
}

fn upcoming_row(ui: &mut Ui, class: &UpcomingClass) {
    record_row(
        ui,
        RecordRow {
            badge: RowBadge::Clock,
            date: class.date,
            start: &class.start,
            end: &class.end,
            caption: Some("Scan the class QR to check in"),
            status: "Upcoming",
            pill_fill: theme::primary_tint(),
            accent: theme::primary(),
        },
    );
}

enum RowBadge {
    Status { kind: AttendanceRowKind, late: bool },
    Clock,
}

struct RecordRow<'a> {
    badge: RowBadge,
    date: NaiveDate,
    start: &'a str,
    end: &'a str,
    caption: Option<&'a str>,
    status: &'a str,
    pill_fill: Color32,
    accent: Color32,
}

/// One class-record card: badge, date over time (caption beneath), and the
/// status pill right-aligned. The badge and pill are centred on the date/time
/// pair so every row lines up the same way regardless of text widths.
fn record_row(ui: &mut Ui, row: RecordRow<'_>) {
    const BADGE: f32 = 34.0;
    const GAP: f32 = 8.0;
    const LINE_GAP: f32 = 2.0;

    theme::card()
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let width = ui.available_width().max(1.0);
            let pill_text = ui.painter().layout_no_wrap(
                row.status.to_owned(),
                theme::font_semi(11.5),
                row.accent,
            );
            let pill_size = Vec2::new(pill_text.size().x + 20.0, 26.0);
            let text_width = (width - BADGE - GAP - pill_size.x - GAP).max(1.0);

            let time = if row.end.trim().is_empty() {
                row.start.to_owned()
            } else {
                format!("{}–{}", row.start, row.end)
            };
            let date = ui.painter().layout(
                row.date.format("%a %d %b").to_string(),
                theme::font_semi(14.0),
                theme::text_strong(),
                text_width,
            );
            let time = ui.painter().layout(
                time,
                theme::font_body(13.0),
                theme::text_strong(),
                text_width,
            );
            let caption = row.caption.map(|caption| {
                ui.painter().layout(
                    caption.to_owned(),
                    theme::font_body(11.5),
                    theme::muted(),
                    text_width,
                )
            });

            let head = date.size().y + LINE_GAP + time.size().y;
            let band = head.max(BADGE);
            let text_offset = (band - head) / 2.0;
            let caption_height = caption
                .as_ref()
                .map_or(0.0, |caption| LINE_GAP + caption.size().y);
            let height = band.max(text_offset + head + caption_height);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
            let centre_y = rect.top() + band / 2.0;
            let painter = ui.painter();

            let badge_centre = egui::pos2(rect.left() + BADGE / 2.0, centre_y);
            painter.circle_filled(badge_centre, BADGE / 2.0, row.accent.gamma_multiply(0.16));
            let stroke = Stroke::new(2.0, row.accent);
            match row.badge {
                RowBadge::Status { kind, late } => {
                    paint_status_mark(painter, badge_centre, kind, late, stroke);
                }
                RowBadge::Clock => paint_clock(painter, badge_centre, stroke),
            }

            let text_x = rect.left() + BADGE + GAP;
            let mut y = rect.top() + text_offset;
            let date_height = date.size().y;
            painter.galley(egui::pos2(text_x, y), date, theme::text_strong());
            y += date_height + LINE_GAP;
            let time_height = time.size().y;
            painter.galley(egui::pos2(text_x, y), time, theme::text_strong());
            y += time_height + LINE_GAP;
            if let Some(caption) = caption {
                painter.galley(egui::pos2(text_x, y), caption, theme::muted());
            }

            let pill_rect = Rect::from_center_size(
                egui::pos2(rect.right() - pill_size.x / 2.0, centre_y),
                pill_size,
            );
            painter.rect_filled(
                pill_rect,
                CornerRadius::same(theme::RADIUS_PILL),
                row.pill_fill,
            );
            painter.galley(
                pill_rect.center() - pill_text.size() / 2.0,
                pill_text,
                row.accent,
            );
        });
}

fn status_text(class: &UiAttendanceClass, kind: AttendanceRowKind) -> &str {
    let status = class.status.trim();
    if !status.is_empty() {
        return status;
    }
    match kind {
        AttendanceRowKind::Attended => "Present",
        AttendanceRowKind::Absent => "Absent",
        AttendanceRowKind::Unmarked => "Unmarked",
    }
}

fn paint_clock(painter: &egui::Painter, centre: egui::Pos2, stroke: Stroke) {
    painter.circle_stroke(centre, 6.0, stroke);
    painter.line_segment([centre, centre + egui::vec2(0.0, -3.5)], stroke);
    painter.line_segment([centre, centre + egui::vec2(3.0, 1.5)], stroke);
}

fn paint_status_mark(
    painter: &egui::Painter,
    centre: egui::Pos2,
    kind: AttendanceRowKind,
    late: bool,
    stroke: Stroke,
) {
    if late {
        paint_clock(painter, centre, stroke);
        return;
    }
    match kind {
        AttendanceRowKind::Attended => {
            painter.add(egui::Shape::line(
                vec![
                    centre + egui::vec2(-5.0, 0.0),
                    centre + egui::vec2(-1.5, 4.0),
                    centre + egui::vec2(5.5, -4.5),
                ],
                stroke,
            ));
        }
        AttendanceRowKind::Absent => {
            painter.line_segment(
                [
                    centre + egui::vec2(-4.5, -4.5),
                    centre + egui::vec2(4.5, 4.5),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    centre + egui::vec2(4.5, -4.5),
                    centre + egui::vec2(-4.5, 4.5),
                ],
                stroke,
            );
        }
        AttendanceRowKind::Unmarked => {
            painter.line_segment(
                [
                    centre + egui::vec2(-4.5, 0.0),
                    centre + egui::vec2(4.5, 0.0),
                ],
                stroke,
            );
        }
    }
}

fn row_caption(class: &UiAttendanceClass, kind: AttendanceRowKind) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(marked) = marked_label(&class.marked_on) {
        parts.push(marked);
    } else {
        match kind {
            AttendanceRowKind::Attended => {}
            AttendanceRowKind::Absent => parts.push("No check-in recorded".to_owned()),
            AttendanceRowKind::Unmarked => parts.push("Not marked yet".to_owned()),
        }
    }
    if class.changed {
        parts.push("Updated".to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Live rows carry an ISO timestamp. Show only the local clock time, which is
/// what the class-record row needs; a placeholder epoch date means unmarked.
fn marked_label(marked_on: &str) -> Option<String> {
    let text = marked_on.trim();
    if text.is_empty() || text.starts_with("1900-01-01") {
        return None;
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(format!(
            "Marked {}",
            parsed.with_timezone(&Local).format("%H:%M")
        ));
    }
    Some(format!("Marked {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn row(status_id: i64, status: &str, marked_on: &str) -> UiAttendanceClass {
        UiAttendanceClass {
            key: "key".to_owned(),
            description: "Class".to_owned(),
            date: NaiveDate::from_ymd_opt(2026, 10, 19).unwrap(),
            start: "13:00".to_owned(),
            end: "14:00".to_owned(),
            status: status.to_owned(),
            status_id,
            marked_on: marked_on.to_owned(),
            changed: false,
        }
    }

    #[test]
    fn counts_split_late_from_absent_and_unmarked() {
        let rows = vec![
            row(apprewrite_api::ATTENDANCE_PRESENT, "Present", ""),
            row(apprewrite_api::ATTENDANCE_ABSENT, "Absent", ""),
            row(
                apprewrite_api::ATTENDANCE_ABSENT_LATE,
                "Absent (Late)",
                "2026-10-19T05:02:00Z",
            ),
            row(0, "Unmarked", ""),
        ];
        let counts = attendance_counts(&rows);
        assert_eq!(
            counts,
            AttendanceCounts {
                present: 1,
                absent: 1,
                late: 1,
                unmarked: 1,
            }
        );
    }

    #[test]
    fn miss_budget_counts_skips_until_the_cap() {
        let lessons = lesson_summary(14, 0, 16);
        assert_eq!(
            miss_budget_label(100.0, lessons),
            "0 of 9 skips used; can miss 9 more before the 70% cap"
        );
        assert_eq!(skip_note(100.0, lessons), None);
        assert_eq!(
            miss_budget_label(70.0, lesson_summary(7, 3, 0)),
            "3 of 3 skips used; no more can be missed before the 70% cap"
        );
        assert_eq!(
            miss_budget_label(93.0, lesson_summary(6, 1, 8)),
            "1 of 4 skips used; can miss 3 more before the 70% cap"
        );
        assert_eq!(
            skip_note(70.0, lesson_summary(7, 3, 0)),
            Some("No skips left before the 70% cap")
        );
        assert_eq!(
            miss_budget_label(60.0, lesson_summary(6, 4, 0)),
            "Below 70% · grade capped"
        );
        assert_eq!(
            skip_note(60.0, lesson_summary(6, 4, 0)),
            Some("Below 70% · grade capped")
        );
        assert_eq!(skip_note(0.0, None), Some("Missable lessons unknown"));
    }

    #[test]
    fn marked_label_shows_only_the_local_clock_time() {
        let label = marked_label("2026-11-13T01:42:32Z").expect("timestamp");
        assert!(label.starts_with("Marked "));
        assert_eq!(label.len(), "Marked ".len() + 5);
        assert!(!label.contains("2026"));
        assert_eq!(marked_label(""), None);
        assert_eq!(marked_label("1900-01-01T00:00:00Z"), None);
    }

    fn class(
        date: NaiveDate,
        start: &str,
        end: &str,
        module_id: &str,
        subject: &str,
        kind: ClassKind,
        repeat_weekly: bool,
    ) -> UiClass {
        UiClass {
            key: format!("{date}-{start}"),
            date,
            subject: subject.to_owned(),
            location: "Blk 31 · #05-12".to_owned(),
            start: start.to_owned(),
            end: end.to_owned(),
            kind,
            seat: String::new(),
            module_id: module_id.to_owned(),
            repeat_weekly,
        }
    }

    fn module(id: &str, name: &str) -> UiModule {
        UiModule {
            id: id.to_owned(),
            code: id.to_owned(),
            name: name.to_owned(),
            attendance_rate: 0.0,
            has_ipl: false,
            has_oal: false,
            examinable: true,
        }
    }

    #[test]
    fn upcoming_uses_the_device_clock_and_skips_tests() {
        let date = NaiveDate::from_ymd_opt(2026, 11, 27).unwrap();
        let now = date.and_hms_opt(12, 0, 0).unwrap();
        let module = module("0138441_CGRCCSF", "Cyber Gov, Risk & Comp");
        let classes = vec![
            class(
                date,
                "13:00",
                "14:00",
                "0138441_CGRCCSF",
                "Cyber Gov, Risk & Comp",
                ClassKind::Ipl,
                false,
            ),
            class(
                date,
                "09:00",
                "10:00",
                "0138441_CGRCCSF",
                "Cyber Gov, Risk & Comp",
                ClassKind::Ipl,
                false,
            ),
            class(
                date,
                "15:00",
                "16:00",
                "0138441_CGRCCSF",
                "Cyber Gov, Risk & Comp",
                ClassKind::Exam,
                false,
            ),
            class(
                date.succ_opt().unwrap(),
                "10:00",
                "11:00",
                "0138441_CGRCCSF",
                "Cyber Gov, Risk & Comp",
                ClassKind::Oal,
                false,
            ),
        ];
        let upcoming = upcoming_for_module(&classes, Some(&module), &module.id, now);
        assert_eq!(upcoming.len(), 2);
        assert_eq!(upcoming[0].date, date);
        assert_eq!(upcoming[0].start, "13:00");
        assert_eq!(upcoming[1].date, date.succ_opt().unwrap());
    }

    #[test]
    fn upcoming_moves_a_weekly_class_to_its_next_occurrence() {
        let now = NaiveDate::from_ymd_opt(2026, 11, 27)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap();
        let module = module("0138441_CGRCCSF", "Cyber Gov, Risk & Comp");
        let monday = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        let classes = vec![class(
            monday,
            "09:00",
            "10:00",
            "0138441_CGRCCSF",
            "Cyber Gov, Risk & Comp",
            ClassKind::Custom,
            true,
        )];
        let upcoming = upcoming_for_module(&classes, Some(&module), &module.id, now);
        assert_eq!(upcoming.len(), 1);
        assert_eq!(
            upcoming[0].date,
            NaiveDate::from_ymd_opt(2026, 11, 30).unwrap()
        );
    }

    #[test]
    fn upcoming_falls_back_to_the_module_name_when_the_schedule_omits_its_id() {
        let date = NaiveDate::from_ymd_opt(2026, 11, 27).unwrap();
        let now = date.and_hms_opt(12, 0, 0).unwrap();
        let module = module("0138441_CGRCCSF", "Cyber Gov, Risk & Comp");
        let classes = vec![class(
            date,
            "13:00",
            "14:00",
            "",
            "Cyber Gov, Risk & Comp",
            ClassKind::Ipl,
            false,
        )];
        let upcoming = upcoming_for_module(&classes, Some(&module), &module.id, now);
        assert_eq!(upcoming.len(), 1);
    }

    #[test]
    fn row_caption_reports_missing_check_in_for_an_absent_row() {
        let absent = row(apprewrite_api::ATTENDANCE_ABSENT, "Absent", "");
        assert_eq!(
            row_caption(
                &absent,
                attendance_row_kind(absent.status_id, &absent.status)
            )
            .as_deref(),
            Some("No check-in recorded")
        );
        let unmarked = row(0, "Unmarked", "");
        assert_eq!(
            row_caption(
                &unmarked,
                attendance_row_kind(unmarked.status_id, &unmarked.status)
            )
            .as_deref(),
            Some("Not marked yet")
        );
    }
}
