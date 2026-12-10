//! Timetable: one Monday–Friday week board with a 3-dot menu for the
//! student's custom classes and for exporting/importing a timetable.
//! Real data only; the board is always the week view.

use chrono::{Datelike, Duration, Local, NaiveDate};
use egui::{
    Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::widgets::{self, HeaderAction};
use apprewrite_api::Screen;
use apprewrite_api::model::{UiClass, clock_minutes, location_parts};
use apprewrite_api::view::ClassDetailsState;
use apprewrite_service::state::AppState;
use apprewrite_theme as theme;

const DAY_LABELS: [&str; 5] = ["MON", "TUE", "WED", "THU", "FRI"];
const COLUMN_GAP: f32 = 2.0;
const WEEK_HOUR_HEIGHT: f32 = 56.0;
const WEEK_TIME_WIDTH: f32 = 36.0;
/// Words that do not contribute a letter to a subject acronym.
const CONNECTORS: [&str; 12] = [
    "&", "and", "of", "the", "for", "in", "to", "with", "a", "an", "on", "at",
];

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    state.auto_load_timetable();
    state.auto_load_oal();

    let classes = state.home_classes();
    let today = Local::now().date_naive();
    let monday = week_anchor(&classes, today);
    let (action, menu) = widgets::header_menu(ui, "Timetable", &week_range(monday), false);
    if action == HeaderAction::Back {
        state.back();
        return None;
    }
    if let Some(response) = menu {
        menu_actions(state, &response);
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());
    if let Some(notice) = state.timetable_notice().map(str::to_owned) {
        widgets::notice(ui, &notice);
    }
    ui.add_space(12.0);

    // A top-level switch keeps CT & Exam one tap away instead of below the
    // whole week board.
    let tab = usize::from(state.timetable_tests_open());
    if let Some(index) = widgets::segmented(ui, &["Timetable", "CT & Exam"], tab) {
        if index == 1 {
            state.show_timetable_tests();
        } else {
            state.show_timetable_tab();
        }
    }
    ui.add_space(12.0);

    if state.timetable_tests_open() {
        tests_panel(ui, state);
    } else {
        let width = ui.available_width().max(1.0);
        let chip_width = ((width - WEEK_TIME_WIDTH - COLUMN_GAP * 4.0) / 5.0).max(1.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = COLUMN_GAP;
            // Narrowed by the row's leading gap so the chips line up with the board's five columns.
            ui.allocate_exact_size(
                Vec2::new((WEEK_TIME_WIDTH - COLUMN_GAP).max(0.0), 48.0),
                Sense::hover(),
            );
            for offset in 0..5 {
                let date = monday + Duration::days(offset);
                day_chip(ui, date, today, chip_width);
            }
        });
        ui.add_space(8.0);

        let visible = week_classes(&classes, monday);
        let mut picked = None;
        if classes.is_empty() {
            let hint = empty_message(state);
            widgets::empty(ui, &hint);
        } else if visible.is_empty() {
            widgets::empty(ui, "No classes Monday–Friday this week.");
        } else {
            week_board(ui, &visible, monday, today, &mut picked);
        }
        if let Some(class) = picked {
            state.open_timetable_detail(class);
        }
    }

    add_modal(ui, state);
    export_modal(ui, state);
    import_modal(ui, state);
    detail_modal(ui, state);
    saved_list_modal(ui, state);
    saved_view_modal(ui, state);
    super::status(ui, state);
    None
}

/// Short subject code for the week tiles. An acronym of the significant
/// words, or the first four letters of a single-word subject.
pub fn short_code(subject: &str) -> String {
    let words: Vec<&str> = subject
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        return "?".to_owned();
    }
    let significant: Vec<&str> = words
        .iter()
        .copied()
        .filter(|word| !is_connector(word))
        .collect();
    // A connector-only subject still gets a readable code from its first word.
    let word = significant.first().copied().unwrap_or(words[0]);
    if significant.len() <= 1 {
        return word.chars().flat_map(char::to_uppercase).take(4).collect();
    }
    significant
        .iter()
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .take(5)
        .collect()
}

fn is_connector(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    CONNECTORS.contains(&lower.as_str())
}

fn monday_of(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// The displayed week's Monday. Weekdays show the current week. From Saturday
/// 00:00 the next academic week takes over, even if the old week's rows are
/// still cached. If the chosen week has no Monday–Friday classes, the week of
/// the earliest class from that Monday onward is shown instead.
fn week_anchor(classes: &[UiClass], today: NaiveDate) -> NaiveDate {
    let monday = monday_of(today);
    let weekend = today.weekday().num_days_from_monday() >= 5;
    let anchor = if weekend {
        monday + Duration::days(7)
    } else {
        monday
    };
    let week_end = anchor + Duration::days(5);
    if classes
        .iter()
        .any(|class| class.date >= anchor && class.date < week_end)
    {
        return anchor;
    }
    classes
        .iter()
        .map(|class| class.date)
        .filter(|date| *date >= anchor)
        .min()
        .map_or(anchor, monday_of)
}

fn week_classes(classes: &[UiClass], monday: NaiveDate) -> Vec<&UiClass> {
    let week_end = monday + Duration::days(5);
    classes
        .iter()
        .filter(|class| class.date >= monday && class.date < week_end)
        .collect()
}

fn week_range(monday: NaiveDate) -> String {
    let friday = monday + Duration::days(4);
    if monday.month() == friday.month() {
        format!("{} – {}", monday.format("%d"), friday.format("%d %b %Y"))
    } else if monday.year() == friday.year() {
        format!("{} – {}", monday.format("%d %b"), friday.format("%d %b %Y"))
    } else {
        format!(
            "{} – {}",
            monday.format("%d %b %Y"),
            friday.format("%d %b %Y")
        )
    }
}

fn empty_message(state: &AppState) -> String {
    format!(
        "{} Use the menu (top right) to add a class.",
        super::empty_hint(&state.view().source, "classes")
    )
}

fn menu_actions(state: &mut AppState, response: &egui::Response) {
    egui::Popup::menu(response).show(|ui| {
        if ui.button("Add class").clicked() {
            state.open_add_modal();
            ui.close();
        }
        if ui.button("Export timetable").clicked() {
            state.open_export_modal();
            ui.close();
        }
        if ui.button("Import timetable").clicked() {
            state.open_import_modal();
            ui.close();
        }
        if ui.button("Saved timetables").clicked() {
            state.open_saved_list();
            ui.close();
        }
        ui.separator();
        let mut show_oal = state.show_oal();
        if ui.checkbox(&mut show_oal, "Show OAL classes").changed() {
            state.set_show_oal(show_oal);
            ui.close();
        }
    });
}

fn day_chip(ui: &mut Ui, date: NaiveDate, today: NaiveDate, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::hover());
    let is_today = date == today;
    let fill = if is_today {
        theme::primary()
    } else {
        Color32::TRANSPARENT
    };
    let foreground = if is_today {
        theme::text_on(theme::primary())
    } else {
        theme::text_strong()
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_CONTROL), fill);
    let weekday = DAY_LABELS[date.weekday().num_days_from_monday() as usize];
    let painter = ui.painter().with_clip_rect(rect.shrink(1.0));
    let label = painter.layout_no_wrap(weekday.to_owned(), theme::font_semi(9.5), foreground);
    let number = painter.layout_no_wrap(date.day().to_string(), theme::font_bold(18.0), foreground);
    let total = label.size().y + 2.0 + number.size().y;
    let top = rect.center().y - total / 2.0;
    painter.galley(
        egui::pos2(rect.center().x - label.size().x / 2.0, top),
        label,
        foreground,
    );
    painter.galley(
        egui::pos2(
            rect.center().x - number.size().x / 2.0,
            top + total - number.size().y,
        ),
        number,
        foreground,
    );
}

/// CT & Exam tab content. Loading and failures stay inside this card; the
/// Timetable tab is unaffected.
fn tests_panel(ui: &mut Ui, state: &mut AppState) {
    if !state.timetable_tests_open() {
        return;
    }
    let mut retry = false;
    widgets::card(ui, |ui| {
        ui.set_min_width(ui.available_width());
        if state.timetable_tests_loading() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0).color(theme::primary()));
                ui.add_space(6.0);
                widgets::caption(ui, "Loading CT & Exam schedules…");
            });
            return;
        }
        if let Some(error) = state.timetable_tests_error().map(str::to_owned) {
            ui.add(
                egui::Label::new(
                    RichText::new(error)
                        .font(theme::font_body(12.5))
                        .color(theme::danger()),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            if theme::small_button(ui, "Retry") {
                retry = true;
            }
            return;
        }
        let Some(tests) = state.timetable_tests() else {
            widgets::caption(ui, "No CT or exam schedule loaded yet.");
            return;
        };
        if tests.is_empty() {
            widgets::body(ui, "No CT or exam classes yet.");
        } else {
            tests_rows(ui, &tests.tests);
        }
        // Release notes stay inline and never split the unified list.
        for note in tests.unreleased() {
            ui.add_space(2.0);
            widgets::caption(ui, note);
        }
    });
    if retry {
        state.retry_timetable_tests();
    }
}

fn tests_rows(ui: &mut Ui, rows: &[UiClass]) {
    for (index, class) in rows.iter().enumerate() {
        if index > 0 {
            ui.add_space(7.0);
        }
        test_row(ui, class);
    }
}

fn test_row(ui: &mut Ui, class: &UiClass) {
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(&class.subject)
                    .font(theme::font_semi(13.5))
                    .color(theme::text_strong()),
            )
            .wrap(),
        );
        // CT and Exam keep their tag; IPL and OAL have none (ClassKind::tag returns None).
        if let Some(tag) = class.kind.tag() {
            let accent = widgets::class_color(class.kind);
            widgets::pill(ui, tag, accent.gamma_multiply(0.16), accent);
        }
    });
    let time = if class.end.trim().is_empty() {
        class.start.clone()
    } else {
        format!("{} – {}", class.start, class.end)
    };
    widgets::caption(
        ui,
        &format!("{} · {time}", class.date.format("%a %d %b %Y")),
    );
    let mut meta = Vec::new();
    if !class.location.trim().is_empty() {
        meta.push(class.location.trim().to_owned());
    }
    if !class.seat.trim().is_empty() {
        meta.push(format!("Seat {}", class.seat.trim()));
    }
    if !meta.is_empty() {
        widgets::caption(ui, &meta.join(" · "));
    }
}

fn timeline_bounds(classes: &[&UiClass]) -> (u32, u32) {
    let mut start = 9 * 60;
    let mut end = 17 * 60;
    for class in classes {
        if let Some(minutes) = clock_minutes(&class.start) {
            start = start.min(minutes / 60 * 60);
        }
        if let Some(minutes) = clock_minutes(&class.end) {
            end = end.max(minutes.div_ceil(60) * 60);
        }
    }
    (start, end.max(start + 60))
}

fn class_rect(grid: Rect, class: &UiClass, start: u32, hour_height: f32) -> Rect {
    let class_start = clock_minutes(&class.start).unwrap_or(start);
    let class_end = clock_minutes(&class.end)
        .unwrap_or(class_start + 60)
        .max(class_start + 15);
    let top = grid.top() + (class_start.saturating_sub(start)) as f32 / 60.0 * hour_height + 2.0;
    let bottom = grid.top() + (class_end.saturating_sub(start)) as f32 / 60.0 * hour_height - 2.0;
    Rect::from_min_max(
        egui::pos2(grid.left() + 1.0, top),
        egui::pos2(grid.right() - 1.0, bottom.max(top + 28.0)),
    )
}

fn paint_hour_grid(ui: &Ui, rect: Rect, time_width: f32, start: u32, end: u32, hour_height: f32) {
    let painter = ui.painter();
    for hour in (start..=end).step_by(60) {
        let y = rect.top() + (hour - start) as f32 / 60.0 * hour_height;
        painter.line_segment(
            [
                egui::pos2(rect.left() + time_width, y),
                egui::pos2(rect.right(), y),
            ],
            Stroke::new(1.0, theme::divider()),
        );
        let value = hour / 60;
        let suffix = if value < 12 { "am" } else { "pm" };
        let twelve = if value % 12 == 0 { 12 } else { value % 12 };
        painter.text(
            egui::pos2(rect.left(), y - 6.0),
            egui::Align2::LEFT_CENTER,
            format!("{twelve}{suffix}"),
            theme::font_semi(12.0),
            theme::text(),
        );
    }
}

fn week_board(
    ui: &mut Ui,
    classes: &[&UiClass],
    monday: NaiveDate,
    today: NaiveDate,
    selected: &mut Option<UiClass>,
) {
    let (start, end) = timeline_bounds(classes);
    let height = (end - start) as f32 / 60.0 * WEEK_HOUR_HEIGHT;
    let width = ui.available_width().max(1.0);
    let column_width = ((width - WEEK_TIME_WIDTH - COLUMN_GAP * 4.0) / 5.0).max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    paint_hour_grid(ui, rect, WEEK_TIME_WIDTH, start, end, WEEK_HOUR_HEIGHT);
    for offset in 0..5 {
        let date = monday + Duration::days(offset);
        let left = rect.left() + WEEK_TIME_WIDTH + offset as f32 * (column_width + COLUMN_GAP);
        let grid = Rect::from_min_size(
            egui::pos2(left, rect.top()),
            Vec2::new(column_width, height),
        );
        if date == today {
            ui.painter().rect_filled(
                grid,
                CornerRadius::same(theme::RADIUS_CONTROL),
                theme::accent().gamma_multiply(0.06),
            );
        }
        let mut day_classes: Vec<&UiClass> = classes
            .iter()
            .copied()
            .filter(|class| class.date == date)
            .collect();
        day_classes.sort_by_key(|class| clock_minutes(&class.start).unwrap_or(u32::MAX));
        for class in merge_week_classes(&day_classes) {
            let class_rect = class_rect(grid, &class, start, WEEK_HOUR_HEIGHT);
            if paint_week_class(ui, &class, class_rect) {
                *selected = Some(class);
            }
        }
    }
}

/// Merge same-day rows that touch or overlap into one continuous tile.
///
/// The server can return a long class as consecutive one-hour rows. Painting
/// each row separately leaves a rounded edge and a small gap at every hour, so
/// a 09:00–12:00 class looks like three cards. Only rows with the same subject,
/// location and kind are merged; different rooms or a CT/exam stay separate.
fn merge_week_classes(classes: &[&UiClass]) -> Vec<UiClass> {
    let mut merged: Vec<UiClass> = Vec::with_capacity(classes.len());
    for class in classes {
        let Some(previous) = merged.last_mut() else {
            merged.push((*class).clone());
            continue;
        };
        let previous_end = clock_minutes(&previous.end).unwrap_or(u32::MAX);
        let next_start = clock_minutes(&class.start).unwrap_or(u32::MIN);
        let same_block = !previous.subject.trim().is_empty()
            && previous
                .subject
                .trim()
                .eq_ignore_ascii_case(class.subject.trim())
            && previous
                .location
                .trim()
                .eq_ignore_ascii_case(class.location.trim())
            && previous.kind == class.kind;
        if same_block && next_start <= previous_end {
            if clock_minutes(&class.end).unwrap_or(0) > previous_end {
                previous.end.clone_from(&class.end);
            }
            continue;
        }
        merged.push((*class).clone());
    }
    merged
}

fn class_color_slot(class: &UiClass) -> usize {
    // Colour is stable per module; a hand-added class has no module id, so its subject is the fallback key.
    let key = if class.module_id.trim().is_empty() {
        class.subject.trim()
    } else {
        class.module_id.trim()
    };
    let hash = key.bytes().fold(0_u32, |hash, byte| {
        hash.wrapping_mul(33).wrapping_add(u32::from(byte))
    });
    (hash % 6) as usize
}

/// Opaque bar fill and readable label for a module color slot in the active theme.
pub fn timetable_bar_colors(slot: usize) -> (Color32, Color32) {
    let accent = match slot {
        0 => theme::primary(),
        1 => theme::info(),
        2 => theme::primary_deep(),
        3 => theme::success(),
        4 => theme::warning(),
        _ => theme::danger(),
    };
    // Keep fills opaque so the hour grid never shows through a lesson.
    let factor = if theme::is_dark() { 0.55 } else { 0.8 };
    let scaled = accent.gamma_multiply(factor);
    let fill = Color32::from_rgb(scaled.r(), scaled.g(), scaled.b());
    (fill, theme::text_on(fill))
}

fn class_interaction(ui: &Ui, rect: Rect, class: &UiClass) -> egui::Response {
    ui.interact(
        rect,
        ui.scope_id().with(("timetable-class", &class.key)),
        Sense::click(),
    )
}

/// Display casing for the week tile's two location lines. `location_parts`
/// owns the parsing; this only matches the design's `Blk 37` / `#04-02` style.
fn week_location_parts(location: &str) -> Option<(String, String)> {
    location_parts(location).map(|(block, unit)| {
        let block = match block.strip_prefix("BLK ") {
            Some(digits) => format!("Blk {digits}"),
            None => block,
        };
        let unit = match unit.strip_prefix("# ") {
            Some(rest) => format!("#{rest}"),
            None => unit,
        };
        (block, unit)
    })
}

fn paint_week_class(ui: &Ui, class: &UiClass, rect: Rect) -> bool {
    let response = class_interaction(ui, rect, class);
    let (fill, foreground) = timetable_bar_colors(class_color_slot(class));
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.5, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let inner = rect.shrink2(Vec2::new(5.0, 5.0));
    let painter = ui.painter_at(inner);
    let secondary = foreground;
    let code_width = inner.width();
    let code = widgets::single_line(
        &painter,
        short_code(&class.subject),
        theme::font_bold(11.5),
        foreground,
        code_width,
    );
    painter.galley(inner.left_top(), code.clone(), foreground);
    let mut top = inner.top() + code.size().y;
    if let Some((block, unit)) = week_location_parts(&class.location) {
        for text in [block, unit] {
            if top + 11.0 > inner.bottom() {
                break;
            }
            let galley = widgets::single_line(
                &painter,
                text,
                theme::font_body(9.5),
                secondary,
                inner.width(),
            );
            painter.galley(egui::pos2(inner.left(), top), galley.clone(), secondary);
            top += galley.size().y;
        }
    } else if !class.location.trim().is_empty() && top + 11.0 <= inner.bottom() {
        let location = widgets::single_line(
            &painter,
            class.location.trim(),
            theme::font_body(9.5),
            secondary,
            inner.width(),
        );
        painter.galley(egui::pos2(inner.left(), top), location, secondary);
    }
    response
        .on_hover_text(format!(
            "{} · {}–{} · {}",
            class.subject, class.start, class.end, class.location
        ))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Height of the import/export editors. Fixed so a pasted timetable scrolls
/// inside the box instead of pushing the buttons off the screen.
const MODAL_IMPORT_HEIGHT: f32 = 200.0;
const MODAL_EXPORT_HEIGHT: f32 = 240.0;

fn field_label(ui: &mut Ui, text: &str) {
    ui.add_space(2.0);
    ui.add(egui::Label::new(
        RichText::new(text)
            .font(theme::font_body(11.5))
            .color(theme::muted()),
    ));
}

fn fixed_scroll_editor(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width().max(1.0);
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(width);
            ui.set_max_height(height);
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, add);
        },
    );
}

fn add_modal(ui: &mut Ui, state: &mut AppState) {
    if !state.add_open() {
        return;
    }
    let mut submit = false;
    let ((), dismiss) = widgets::modal(ui.ctx(), "add-class", |ui| {
        widgets::title(ui, "Add class");
        ui.add_space(4.0);
        let before = state.add_form().clone();
        // Keep the submit action above the fields so the soft keyboard cannot
        // cover it; a failed submit reports its error right below.
        if theme::cta(ui, "Add class", true) {
            // Surrender the active text edit so the Android IME hides.
            ui.ctx().memory_mut(|memory| memory.stop_text_input());
            submit = true;
        }
        if !state.add_error().is_empty() {
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(state.add_error())
                        .font(theme::font_body(12.0))
                        .color(theme::danger()),
                )
                .wrap(),
            );
        }
        ui.add_space(4.0);
        field_label(ui, "Subject");
        ui.add(
            egui::TextEdit::singleline(&mut state.add_form_mut().subject)
                .desired_width(f32::INFINITY)
                .hint_text("e.g. Industrial Automation"),
        );
        field_label(ui, "Weekday (repeats every week)");
        ui.horizontal_wrapped(|ui| {
            for (index, label) in ["Mon", "Tue", "Wed", "Thu", "Fri"].iter().enumerate() {
                let selected = state.add_form().weekday == Some(index as u8);
                if ui.selectable_label(selected, *label).clicked() {
                    state.add_form_mut().weekday = Some(index as u8);
                }
            }
        });
        field_label(ui, "Start / End (HH:MM)");
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - 8.0) / 2.0).max(80.0);
            ui.add_sized(
                Vec2::new(width, theme::TOUCH),
                egui::TextEdit::singleline(&mut state.add_form_mut().start).char_limit(5),
            );
            ui.add_sized(
                Vec2::new(width, theme::TOUCH),
                egui::TextEdit::singleline(&mut state.add_form_mut().end).char_limit(5),
            );
        });
        field_label(ui, "Blk / #");
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - 8.0) / 2.0).max(80.0);
            ui.add_sized(
                Vec2::new(width, theme::TOUCH),
                egui::TextEdit::singleline(&mut state.add_form_mut().blk)
                    .char_limit(3)
                    .hint_text("Blk 37"),
            );
            ui.add_sized(
                Vec2::new(width, theme::TOUCH),
                egui::TextEdit::singleline(&mut state.add_form_mut().unit)
                    .char_limit(5)
                    .hint_text("04-02"),
            );
        });
        // Any edit invalidates the previous inline error; the next submit validates again.
        if state.add_form() != &before {
            state.clear_add_error();
        }
    });
    if submit {
        let _ = state.add_custom_class();
    }
    if dismiss {
        state.dismiss_overlay();
    }
}

fn export_modal(ui: &mut Ui, state: &mut AppState) {
    if !state.export_open() {
        return;
    }
    let mut copied = false;
    let json = state.export_timetable_json();
    let copied_id = egui::Id::unique("timetable_export_copied_until");
    let now = ui.input(|input| input.time);
    let copied_until = ui
        .ctx()
        .data(|data| data.get_temp::<f64>(copied_id).unwrap_or(0.0));
    let ((), dismiss) = widgets::modal(ui.ctx(), "export-timetable", |ui| {
        widgets::title(ui, "Export timetable");
        widgets::caption(
            ui,
            "Share this JSON. It contains this week's timetable entries only.",
        );
        ui.add_space(4.0);
        // Keep Copy above the editor so it stays reachable with the soft keyboard open.
        ui.horizontal(|ui| {
            if theme::small_button(ui, "Copy") {
                ui.ctx().memory_mut(|memory| memory.stop_text_input());
                // eframe's copy command is not bridged to the Android
                // clipboard; the platform call is. Keep the ctx path as the
                // desktop fallback.
                if apprewrite_platform::copy_to_clipboard(&json).is_err() {
                    ui.ctx().copy_text(json.clone());
                }
                ui.ctx()
                    .data_mut(|data| data.insert_temp(copied_id, now + 2.5));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
                copied = true;
            }
            if now < copied_until {
                widgets::caption(ui, "Copied to clipboard");
            }
        });
        ui.add_space(6.0);
        let mut text: &str = json.as_str();
        fixed_scroll_editor(ui, MODAL_EXPORT_HEIGHT, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut text)
                    .desired_width(f32::INFINITY)
                    .desired_rows(10)
                    .code_editor(),
            );
        });
    });
    if copied {
        state.note_timetable_copied();
    }
    if dismiss {
        state.dismiss_overlay();
    }
}

fn import_modal(ui: &mut Ui, state: &mut AppState) {
    if !state.import_open() {
        return;
    }
    let mut submit = false;
    let ((), dismiss) = widgets::modal(ui.ctx(), "import-timetable", |ui| {
        widgets::title(ui, "Import timetable");
        widgets::caption(
            ui,
            "Paste an exported NPGo timetable or a JSON array of classes. It is saved \
             under the owner's name in Saved timetables.",
        );
        ui.add_space(4.0);
        // Keep Import above the editor so the soft keyboard cannot cover it; a
        // failed import reports its error right below.
        if theme::cta(ui, "Import", true) {
            // Surrender the active text edit so the Android IME hides after both outcomes.
            ui.ctx().memory_mut(|memory| memory.stop_text_input());
            submit = true;
        }
        if !state.import_error().is_empty() {
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(state.import_error())
                        .font(theme::font_body(12.0))
                        .color(theme::danger()),
                )
                .wrap(),
            );
        }
        ui.add_space(4.0);
        fixed_scroll_editor(ui, MODAL_IMPORT_HEIGHT, |ui| {
            ui.add(
                egui::TextEdit::multiline(state.import_text_mut())
                    .desired_width(f32::INFINITY)
                    .desired_rows(8)
                    .hint_text("{ \"format\": \"npgo.timetable\", … }")
                    .code_editor(),
            );
        });
    });
    if submit {
        let _ = state.import_timetable_from_text();
    }
    if dismiss {
        state.dismiss_overlay();
    }
}

fn detail_modal(ui: &mut Ui, state: &mut AppState) {
    let Some(class) = state.selected_class().cloned() else {
        return;
    };
    // A custom class has no server-side teacher list, so it has no cache entry and the section stays absent.
    let teacher_state = state.class_details(&class.key).cloned();
    let can_delete = state.can_delete_custom(&class.key);
    let mut delete = false;
    let mut copied_email = None;
    let ((), dismiss) = widgets::modal(ui.ctx(), ("class-details", class.key.clone()), |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(&class.subject)
                    .font(theme::font_semi(20.0))
                    .color(theme::primary_text()),
            )
            .wrap(),
        );
        ui.add_space(4.0);
        if class.repeat_weekly {
            widgets::labelled(
                ui,
                "Repeats",
                &format!("Every {}", apprewrite_api::model::weekday_name(class.date)),
            );
        } else {
            widgets::labelled(ui, "Date", &class.date.format("%A, %d %B %Y").to_string());
        }
        widgets::labelled(ui, "Time", &format!("{} – {}", class.start, class.end));
        widgets::labelled(
            ui,
            "Location",
            if class.location.trim().is_empty() {
                "—"
            } else {
                &class.location
            },
        );
        teacher_section(ui, teacher_state.as_ref(), &mut copied_email);
        ui.add_space(4.0);
        // IPL and OAL kinds have no tag, so no pill is rendered for them.
        if let Some(tag) = class.kind.tag() {
            widgets::pill(
                ui,
                tag,
                widgets::class_color(class.kind).gamma_multiply(0.16),
                widgets::class_color(class.kind),
            );
        }
        ui.add_space(8.0);
        if !class.seat.is_empty() {
            widgets::labelled(ui, "Seat", &class.seat);
        }
        if !class.module_id.is_empty() {
            widgets::labelled(ui, "Module", &class.module_id);
        }
        ui.add_space(10.0);
        if can_delete && theme::ghost(ui, "Delete class") {
            delete = true;
        }
    });
    if copied_email.is_some() {
        state.note_teacher_email_copied();
    }
    if delete {
        state.delete_custom_class(&class.key);
    } else if dismiss {
        state.dismiss_overlay();
    }
}

/// Teacher rows directly under the course title. Pending and failed lookups
/// stay quiet and inline; the date/time/location/delete sections below are
/// always rendered.
fn teacher_section(
    ui: &mut Ui,
    state: Option<&ClassDetailsState>,
    copied_email: &mut Option<String>,
) {
    let Some(state) = state else {
        return;
    };
    ui.add_space(6.0);
    match state {
        ClassDetailsState::Pending => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0).color(theme::primary()));
                ui.add_space(6.0);
                widgets::caption(ui, "Loading teacher details…");
            });
        }
        ClassDetailsState::Unavailable => {
            widgets::caption(ui, "Teacher details unavailable");
        }
        ClassDetailsState::Loaded(teachers) if teachers.is_empty() => {
            widgets::caption(ui, "No teacher listed for this class");
        }
        ClassDetailsState::Loaded(teachers) => {
            for (index, teacher) in teachers.iter().enumerate() {
                if index > 0 {
                    ui.add_space(4.0);
                }
                // Keep the name/email block and its copy action on one row so several
                // teachers stay visible without scrolling.
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        if !teacher.name.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&teacher.name)
                                        .font(theme::font_semi(13.0))
                                        .color(theme::text_strong()),
                                )
                                .wrap(),
                            );
                        }
                        if !teacher.email.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&teacher.email)
                                        .font(theme::font_body(12.0))
                                        .color(theme::muted()),
                                )
                                .wrap(),
                            );
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !teacher.email.is_empty() && theme::small_button(ui, "Copy") {
                            if apprewrite_platform::copy_to_clipboard(&teacher.email).is_err() {
                                ui.ctx().copy_text(teacher.email.clone());
                            }
                            *copied_email = Some(teacher.email.clone());
                        }
                    });
                });
            }
        }
    }
    ui.add_space(6.0);
}

fn saved_list_modal(ui: &mut Ui, state: &mut AppState) {
    if !state.saved_list_open() {
        return;
    }
    let entries = state.saved_timetables().to_vec();
    let mut view = None;
    let mut delete = None;
    let ((), dismiss) = widgets::modal(ui.ctx(), "saved-timetables", |ui| {
        widgets::title(ui, "Saved timetables");
        ui.add_space(4.0);
        if entries.is_empty() {
            widgets::body(
                ui,
                "No saved timetables yet. Import an exported timetable to save it here.",
            );
            return;
        }
        for entry in &entries {
            widgets::card(ui, |ui| {
                widgets::title(ui, &entry.owner);
                widgets::caption(
                    ui,
                    &format!(
                        "{} class(es) · saved {}",
                        entry.classes.len(),
                        saved_date(&entry.saved_at)
                    ),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if theme::small_button(ui, "View") {
                        view = Some(entry.id.clone());
                    }
                    if theme::small_button(ui, "Delete") {
                        delete = Some(entry.id.clone());
                    }
                });
            });
            ui.add_space(6.0);
        }
    });
    if let Some(id) = view {
        state.open_saved_view(&id);
    } else if let Some(id) = delete {
        let _ = state.delete_saved_timetable(&id);
    } else if dismiss {
        state.dismiss_overlay();
    }
}

fn saved_view_modal(ui: &mut Ui, state: &mut AppState) {
    let Some(id) = state.saved_view().map(str::to_owned) else {
        return;
    };
    let Some(entry) = state.saved_timetable(&id).cloned() else {
        state.dismiss_overlay();
        return;
    };
    let today = Local::now().date_naive();
    let mut classes: Vec<UiClass> = entry
        .classes
        .iter()
        .filter_map(|class| apprewrite_api::model::class_on_date(class, today))
        .collect();
    classes.sort_by_key(|class| clock_minutes(&class.start).unwrap_or(u32::MAX));
    let ((), dismiss) = widgets::modal(ui.ctx(), ("saved-person", id.clone()), |ui| {
        widgets::title(ui, &entry.owner);
        widgets::caption(ui, "Classes today");
        ui.add_space(4.0);
        if classes.is_empty() {
            widgets::body(ui, "No classes today.");
            return;
        }
        for class in &classes {
            widgets::card(ui, |ui| {
                widgets::title(ui, &class.subject);
                widgets::labelled(ui, "Time", &format!("{} – {}", class.start, class.end));
                widgets::labelled(
                    ui,
                    "Location",
                    if class.location.trim().is_empty() {
                        "—"
                    } else {
                        &class.location
                    },
                );
            });
            ui.add_space(6.0);
        }
    });
    if dismiss {
        state.dismiss_overlay();
    }
}

fn saved_date(saved_at: &str) -> &str {
    if saved_at.is_empty() {
        return "date unknown";
    }
    saved_at.get(..10).unwrap_or(saved_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use apprewrite_api::model::ClassKind;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn class(date: NaiveDate, subject: &str) -> UiClass {
        UiClass {
            key: subject.to_owned(),
            date,
            subject: subject.to_owned(),
            location: "BLK 1".to_owned(),
            start: "09:00".to_owned(),
            end: "10:00".to_owned(),
            kind: ClassKind::Ipl,
            seat: String::new(),
            module_id: String::new(),
            repeat_weekly: false,
        }
    }

    #[test]
    fn touching_same_class_rows_merge_into_one_week_block() {
        let day = date(2026, 11, 27);
        let mut first = class(day, "Industrial Automation");
        first.start = "09:00".to_owned();
        first.end = "10:00".to_owned();
        let mut second = class(day, "Industrial Automation");
        second.start = "10:00".to_owned();
        second.end = "12:00".to_owned();
        let mut other_room = class(day, "Industrial Automation");
        other_room.location = "BLK 2".to_owned();
        other_room.start = "13:00".to_owned();
        other_room.end = "14:00".to_owned();

        let merged = merge_week_classes(&[&first, &second, &other_room]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].start, "09:00");
        assert_eq!(merged[0].end, "12:00");
        assert_eq!(merged[1].location, "BLK 2");
    }

    #[test]
    fn subject_acronyms_skip_connectors_and_punctuation() {
        assert_eq!(short_code("Industrial Automation"), "IA");
        assert_eq!(short_code("Cyber Gov, Risk & Comp"), "CGRC");
        assert_eq!(short_code("Introduction to Programming"), "IP");
        assert_eq!(short_code("DESIGN OF SYSTEMS"), "DS");
        assert_eq!(short_code("Data, Analysis & Visualisation"), "DAV");
    }

    #[test]
    fn single_word_subjects_use_four_letters_and_empty_is_question_mark() {
        assert_eq!(short_code("Mathematics"), "MATH");
        assert_eq!(short_code("IA"), "IA");
        assert_eq!(short_code("  "), "?");
        assert_eq!(short_code("— , ."), "?");
        assert_eq!(short_code("The"), "THE");
    }

    #[test]
    fn acronyms_are_capped_at_five_characters() {
        assert_eq!(short_code("One Two Three Four Five Six"), "OTTFF");
    }

    #[test]
    fn week_location_parts_use_the_design_casing() {
        assert_eq!(
            week_location_parts("BLK 37 #04-02"),
            Some(("Blk 37".to_owned(), "#04-02".to_owned()))
        );
        assert_eq!(
            week_location_parts("Blk 31, Room 2 #05-12"),
            Some(("Blk 31".to_owned(), "#05-12".to_owned()))
        );
        assert_eq!(week_location_parts("TBC"), None);
    }

    #[test]
    fn class_tile_fills_keep_copy_readable_in_both_themes() {
        fn luminance(color: egui::Color32) -> f32 {
            fn channel(value: u8) -> f32 {
                let value = f32::from(value) / 255.0;
                if value <= 0.040_45 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            }
            0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
        }
        fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }

        let ctx = egui::Context::default();
        for preference in [
            apprewrite_theme::ThemePreference::Light,
            apprewrite_theme::ThemePreference::Dark,
        ] {
            apprewrite_theme::apply(&ctx, preference, None);
            let factor = if apprewrite_theme::is_dark() {
                0.55
            } else {
                0.8
            };
            for (slot, accent) in [
                apprewrite_theme::primary(),
                apprewrite_theme::info(),
                apprewrite_theme::primary_deep(),
                apprewrite_theme::success(),
                apprewrite_theme::warning(),
                apprewrite_theme::danger(),
            ]
            .into_iter()
            .enumerate()
            {
                let scaled = accent.gamma_multiply(factor);
                let fill = egui::Color32::from_rgb(scaled.r(), scaled.g(), scaled.b());
                let (actual, copy) = timetable_bar_colors(slot);
                assert_eq!(actual, fill);
                assert!(
                    contrast(copy, fill) >= 4.5,
                    "{preference:?} tile fill {fill:?} copy {copy:?} = {}",
                    contrast(copy, fill)
                );
            }
        }
    }

    #[test]
    fn module_colour_is_stable_and_uses_theme_tokens() {
        let monday = date(2026, 11, 23);
        let mut first = class(monday, "Cyber Ops & Threat Intel");
        let mut second = first.clone();
        second.location = "BLK 99".to_owned();
        second.seat = "A1".to_owned();
        assert_eq!(class_color_slot(&first), class_color_slot(&second));
        assert!(class_color_slot(&first) < 6);
        first.module_id = "WD101".to_owned();
        second.module_id = first.module_id.clone();
        second.subject = "Web Development Lab".to_owned();
        assert_eq!(class_color_slot(&first), 1);
        assert_eq!(class_color_slot(&first), class_color_slot(&second));
    }

    #[test]
    fn week_anchor_uses_the_current_week_when_it_has_weekday_classes() {
        // Wednesday 25 Nov 2026; Monday is the 23rd.
        let today = date(2026, 11, 25);
        let classes = vec![class(today, "Industrial Automation")];
        assert_eq!(week_anchor(&classes, today), date(2026, 11, 23));
    }

    #[test]
    fn week_anchor_rolls_to_next_week_on_saturday() {
        // Saturday 28 Nov 2026; the next academic Monday is the 30th.
        let saturday = date(2026, 11, 28);
        let classes = vec![
            class(date(2026, 11, 23), "Last week"),
            class(date(2026, 11, 30), "Next week"),
        ];
        assert_eq!(week_anchor(&classes, saturday), date(2026, 11, 30));

        // Cached older rows must not pull the board back to the finished week.
        let finished = vec![class(date(2026, 11, 23), "Last week")];
        assert_eq!(week_anchor(&finished, saturday), date(2026, 11, 30));
    }

    #[test]
    fn week_anchor_jumps_to_the_earliest_upcoming_week() {
        let today = date(2026, 11, 25);
        let next_week = vec![class(date(2026, 12, 1), "Cyber Ops")];
        assert_eq!(week_anchor(&next_week, today), date(2026, 11, 30));
        // Only past classes keep the current week, which then shows the
        // truthful empty state.
        let past = vec![class(date(2026, 11, 10), "Cyber Ops")];
        assert_eq!(week_anchor(&past, today), date(2026, 11, 23));
    }

    #[test]
    fn week_classes_are_limited_to_monday_through_friday() {
        let monday = date(2026, 11, 23);
        let classes = vec![
            class(monday, "Monday"),
            class(monday + Duration::days(4), "Friday"),
            class(monday + Duration::days(5), "Saturday"),
            class(monday + Duration::days(6), "Sunday"),
        ];
        let visible = week_classes(&classes, monday);
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].subject, "Monday");
        assert_eq!(visible[1].subject, "Friday");
    }

    /// A long pasted document must scroll inside the fixed editor instead of
    /// growing the modal and pushing its buttons off the screen.
    #[test]
    fn fixed_json_editor_keeps_its_height_with_a_long_document() {
        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(430.0, 900.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.1),
            ..Default::default()
        };
        let mut text = "{\"a\":1}\n".repeat(400);
        let mut used_height = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(400.0);
            let before = ui.min_rect().height();
            fixed_scroll_editor(ui, 200.0, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_width(f32::INFINITY)
                        .code_editor(),
                );
            });
            used_height = ui.min_rect().height() - before;
        });
        output.textures_delta.clear();
        assert!(
            used_height <= 201.0,
            "editor grew to {used_height} instead of staying fixed"
        );
    }

    /// A phone-width board must fit its five columns without horizontal
    /// growth from tiles, weekday headers or the week caption.
    #[test]
    fn five_day_board_fits_a_phone_width() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-timetable-layout-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = apprewrite_service::state::AppState::new(Some(dir.clone()));
        let monday = monday_of(Local::now().date_naive());
        state.seed_custom_classes(
            (0..5)
                .map(|offset| {
                    let mut row = class(monday + Duration::days(offset), "Cyber Gov, Risk & Comp");
                    row.location = "BLK 1, Room 2, Level 3".to_owned();
                    row
                })
                .collect(),
        );

        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(430.0, 900.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.1),
            ..Default::default()
        };
        let mut board_width = 0.0;
        let mut output = ctx.run_ui(input, |root| {
            root.set_width(screen.width());
            self::ui(root, &mut state);
            board_width = root.min_rect().width();
        });
        output.textures_delta.clear();
        assert!(
            board_width <= screen.width() + 0.5,
            "board grew to {board_width} on a {} wide screen",
            screen.width()
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    /// The open CT & Exam panel must keep its unified rows inside the phone
    /// width, including an inline release notice.
    #[test]
    fn ct_exam_panel_fits_a_phone_width() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-timetable-tests-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = apprewrite_service::state::AppState::new(Some(dir.clone()));
        state.enter_live("Live Student");
        state.set_timetable_auto_loaded_fixture(true);
        state.seed_timetable_tests(apprewrite_api::model::TimetableTests {
            tests: vec![
                {
                    let mut row = class(
                        monday_of(Local::now().date_naive()),
                        "Cyber Gov, Risk & Comp",
                    );
                    row.kind = ClassKind::CommonTest;
                    row.location = "BLK 37, Room 2, Level 3".to_owned();
                    row.seat = "C12".to_owned();
                    row
                },
                {
                    let mut row = class(
                        monday_of(Local::now().date_naive()) + Duration::days(2),
                        "Exam",
                    );
                    row.kind = ClassKind::Exam;
                    row
                },
            ],
            ct_released: true,
            exam_released: false,
            ct_list_had_rows: true,
            exam_list_had_rows: false,
        });

        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(430.0, 900.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.1),
            ..Default::default()
        };
        let mut width = 0.0;
        let mut output = ctx.run_ui(input, |root| {
            root.set_width(screen.width());
            self::ui(root, &mut state);
            width = root.min_rect().width();
        });
        output.textures_delta.clear();
        assert!(
            width <= screen.width() + 0.5,
            "CT & Exam panel grew to {width} on a {} wide screen",
            screen.width()
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
