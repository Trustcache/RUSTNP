//! Reusable UI pieces shared by every screen.
//!
//! Layout rules for this module: interactive controls always reserve at least
//! `theme::TOUCH` points, rows are sized from the *current* available width
//! (never a fixed width that can exceed a phone viewport), and text wraps
//! inside its own column. These rules keep the Android hit-testing surface
//! predictable even on narrow or oddly-scaled displays.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Galley, Layout, Rect, RichText, Sense,
    Stroke, StrokeKind, Vec2,
};

use apprewrite_api::{Screen, UiError};
use apprewrite_theme as theme;

/// Colour that identifies a class kind on Home, the Timetable board and the
/// class detail sheet. App presentation policy, kept out of the theme crate so
/// the visual language stays independent of NPGo view models.
pub fn class_color(kind: apprewrite_api::model::ClassKind) -> Color32 {
    use apprewrite_api::model::ClassKind;
    match kind {
        ClassKind::Ipl => theme::primary(),
        ClassKind::Oal => theme::info(),
        ClassKind::CommonTest => theme::warning(),
        ClassKind::Exam => theme::danger(),
        ClassKind::Custom => theme::success(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderAction {
    None,
    Back,
    Refresh,
}

/// What a bottom-navigation tap should do. `ScanAttendance` is not a screen:
/// it opens the platform QR scanner and lands on Attendance once a code is
/// accepted, so the scanner never becomes a dead tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavAction {
    Screen(Screen),
    ScanAttendance,
}

/// Pull-to-refresh observes the pointer without claiming the scroll area's drag.
#[derive(Debug, Default)]
pub struct PullRefresh {
    origin: Option<egui::Pos2>,
    distance: f32,
    settle: Option<PullSettle>,
    reduce_motion: bool,
}

#[derive(Debug, Clone, Copy)]
struct PullSettle {
    start: f64,
    y: f32,
    velocity: f32,
    progress: f32,
    phase: PullPhase,
}

#[derive(Debug, Clone, Copy)]
enum PullPhase {
    Returning,
    Refreshing,
    Finishing { opacity: f32 },
}

impl PullSettle {
    fn position(self, now: f64, target: f32) -> (f32, f32) {
        // Closed-form critically damped spring: resume from the last position
        // and velocity without frame-rate-dependent integration.
        let t = (now - self.start).max(0.0) as f32;
        let rate = 18.0;
        let offset = self.y - target;
        let slope = self.velocity + rate * offset;
        let decay = (-rate * t).exp();
        (
            target + (offset + slope * t) * decay,
            (self.velocity - rate * slope * t) * decay,
        )
    }
}

impl PullRefresh {
    const THRESHOLD: f32 = 64.0;
    const HIDDEN_Y: f32 = -18.0;
    const REST_Y: f32 = 34.0;
    const RADIUS: f32 = 16.0;
    const PULSE_SECS: f64 = 1.2;

    /// Scroll the current body and run the pull gesture around it. Returns the
    /// body's value and whether the user completed a pull-to-refresh.
    pub fn body<R>(
        ui: &mut egui::Ui,
        id_salt: impl std::hash::Hash + std::fmt::Debug,
        pull: &mut Self,
        at_top: &mut bool,
        max_height: Option<f32>,
        busy: bool,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> (R, bool) {
        let was_at_top = *at_top;
        let mut area = egui::ScrollArea::vertical()
            .id_salt(id_salt)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink([false, false])
            .stick_to_bottom(false);
        if let Some(height) = max_height {
            area = area.max_height(height);
        }
        let output = area.show(ui, |ui| {
            let inner = add(ui);
            // Invisible slack so short screens still get the rubber band
            // without changing the laid-out height.
            let slack = ui.available_height() + 1.0;
            if slack > 0.0 {
                ui.add_space(slack);
            }
            inner
        });
        *at_top = output.state.clamped_offset().y <= 0.5;
        let triggered = pull.update(ui, output.inner_rect, was_at_top, *at_top, busy);
        pull.paint(ui, output.inner_rect);
        (output.inner, triggered)
    }

    /// Forget any drag when the route changes.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn update(
        &mut self,
        ui: &egui::Ui,
        body: Rect,
        was_at_top: bool,
        at_top: bool,
        busy: bool,
    ) -> bool {
        let ctx = ui.ctx();
        let (now, pressed, released, down, origin, pos, velocity, cancelled) = ctx.input(|input| {
            (
                input.time,
                input.pointer.primary_pressed(),
                input.pointer.primary_released(),
                input.pointer.primary_down(),
                input.pointer.press_origin(),
                input.pointer.interact_pos(),
                input.pointer.velocity().y,
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Touch {
                            phase: egui::TouchPhase::Cancel,
                            ..
                        }
                    )
                }),
            )
        });
        self.update_work(now, busy);
        let blocked = ctx.any_popup_open() || ctx.egui_wants_keyboard_input();
        if pressed && was_at_top && !busy && !blocked {
            self.origin = origin.filter(|pos| body.contains(*pos));
            if self.origin.is_some() {
                self.reduce_motion = ui.style().animation_time <= 0.0
                    || !apprewrite_platform::system_animations_enabled();
            }
        }
        let Some(origin) = self.origin else {
            return false;
        };
        let usable = at_top && !busy && !blocked && !cancelled;
        if usable && (down || released) {
            // Use the same finger distance with or without native rubber-banding.
            self.distance = pos.map_or(0.0, |pos| {
                let delta = pos - origin;
                if delta.y > delta.x.abs() {
                    delta.y
                } else {
                    0.0
                }
            });
            if !released {
                return false;
            }
        }
        let trigger = usable && released && self.distance >= Self::THRESHOLD;
        if self.distance > 0.0 {
            let (y, derivative) = self.drag_position();
            // A regrab may still be following the previous retraction until
            // the finger catches up: release from whichever is visible.
            if self
                .settle
                .is_none_or(|s| s.position(now, Self::HIDDEN_Y).0 < y)
            {
                self.settle = Some(PullSettle {
                    start: now,
                    y,
                    velocity: (velocity * derivative).clamp(-180.0, 180.0),
                    progress: self.progress(),
                    phase: PullPhase::Returning,
                });
            }
        }
        self.origin = None;
        self.distance = 0.0;
        trigger
    }

    /// Called only once the app has accepted the release and queued work.
    pub fn refresh_started(&mut self, ctx: &egui::Context) {
        if let Some(settle) = &mut self.settle {
            settle.phase = PullPhase::Refreshing;
            ctx.request_repaint();
        }
    }

    fn update_work(&mut self, now: f64, busy: bool) {
        let Some(settle) = &mut self.settle else {
            return;
        };
        match settle.phase {
            PullPhase::Refreshing if !busy => {
                let (y, velocity) = settle.position(now, Self::REST_Y);
                let (progress, opacity) = Self::refresh_dot(now - settle.start);
                self.settle = (!self.reduce_motion).then_some(PullSettle {
                    start: now,
                    y,
                    velocity,
                    progress,
                    phase: PullPhase::Finishing { opacity },
                });
            }
            PullPhase::Refreshing => {}
            _ if self.reduce_motion || settle.position(now, Self::HIDDEN_Y).0 <= -Self::RADIUS => {
                self.settle = None;
            }
            _ => {}
        }
    }

    fn progress(&self) -> f32 {
        (self.distance / Self::THRESHOLD).clamp(0.0, 1.0)
    }

    fn drag_position(&self) -> (f32, f32) {
        let scale = 36.0;
        let max_travel = 82.0;
        let sum = scale + self.distance;
        (
            Self::HIDDEN_Y + max_travel * self.distance / sum,
            max_travel * scale / (sum * sum),
        )
    }

    fn refresh_dot(elapsed: f64) -> (f32, f32) {
        let phase = (elapsed.max(0.0) % Self::PULSE_SECS / Self::PULSE_SECS) as f32;
        // The filled circle reaches the outline before the next pulse;
        // fade its edge late in the cycle so the restart is not a flash.
        (
            (phase / 0.88).min(1.0),
            1.0 - ((phase - 0.88) / 0.12).clamp(0.0, 1.0),
        )
    }

    fn paint(&self, ui: &egui::Ui, body: Rect) {
        let now = ui.input(|input| input.time);
        let mut y = Self::HIDDEN_Y;
        let mut progress = 0.0;
        let mut dot_opacity = 1.0;
        let mut active = false;
        let mut reanimate = false;
        if let Some(settle) = self.settle {
            let refreshing = matches!(settle.phase, PullPhase::Refreshing);
            if !self.reduce_motion {
                let target = if refreshing {
                    Self::REST_Y
                } else {
                    Self::HIDDEN_Y
                };
                y = settle.position(now, target).0;
                reanimate = y > -Self::RADIUS || refreshing;
            } else if refreshing {
                y = Self::REST_Y;
            }
            progress = settle.progress;
            match settle.phase {
                PullPhase::Refreshing => {
                    active = true;
                    (progress, dot_opacity) = if self.reduce_motion {
                        (0.45, 1.0)
                    } else {
                        Self::refresh_dot(now - settle.start)
                    };
                }
                PullPhase::Finishing { opacity } => {
                    active = true;
                    dot_opacity = opacity;
                }
                PullPhase::Returning => {}
            }
        }
        if self.distance > 0.0 {
            let drag_y = if self.reduce_motion {
                Self::REST_Y
            } else {
                self.drag_position().0
            };
            if drag_y >= y {
                y = drag_y;
                progress = self.progress();
                dot_opacity = 1.0;
                active = false;
            }
        }
        if y <= -Self::RADIUS || !ui.is_rect_visible(body) {
            return;
        }

        let center = egui::pos2(body.center().x, body.top() + y);
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(body));
        let fade = ((y + Self::RADIUS) / (Self::RADIUS * 2.0)).clamp(0.0, 1.0);
        let accented = active || progress >= 1.0;
        let outline = if accented {
            theme::primary_text()
        } else {
            theme::muted()
        };
        let radius = Self::RADIUS - 0.75;
        let dot_radius = egui::lerp(1.8..=(radius - 0.75), progress);
        painter.circle_filled(center, Self::RADIUS, theme::surface().gamma_multiply(fade));
        painter.circle_filled(
            center,
            dot_radius,
            theme::primary_text().gamma_multiply(fade * dot_opacity),
        );
        painter.circle_stroke(
            center,
            radius,
            Stroke::new(1.5, outline.gamma_multiply(fade)),
        );
        if reanimate {
            ui.ctx().request_repaint();
        }
    }
}

/// The small vector icon set used by navigation and feature rows. Drawing
/// icons avoids depending on an emoji font, which renders as tofu on some
/// Android builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Home,
    Calendar,
    Grid,
    Bell,
    More,
    MoreVertical,
    Scan,
    Refresh,
    Back,
    ChevronRight,
    Document,
    Wallet,
    Info,
    Person,
    Lock,
    Gear,
}

/// One-line text with an ellipsis when the available column is too narrow.
pub fn single_line(
    painter: &egui::Painter,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(
        text.into(),
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = width.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    painter.layout_job(job)
}

/// Wrapped copy that can also break long URLs, identifiers and hashes.
pub fn wrapped_line(
    painter: &egui::Painter,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(
        text.into(),
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = width.max(1.0);
    job.wrap.break_anywhere = true;
    painter.layout_job(job)
}

/// Wrapped prose that breaks between words, never inside one (unless a
/// single word is wider than the line).
pub fn wrapped_words(
    painter: &egui::Painter,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(
        text.into(),
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = width.max(1.0);
    job.wrap.break_anywhere = false;
    painter.layout_job(job)
}

pub fn truncated_text(ui: &mut egui::Ui, text: &str, font: FontId, color: Color32) {
    let width = ui.available_width();
    let galley = single_line(ui.painter(), text, font, color, width);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, color);
}

pub fn wrapped_text(ui: &mut egui::Ui, text: &str, font: FontId, color: Color32) {
    let width = ui.available_width();
    let galley = wrapped_line(ui.painter(), text, font, color, width);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, color);
}

/// Section-level heading with wrapping. Screens use this instead of the
/// implicit body style so every title has the same weight and colour.
pub fn title(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font_semi(18.0))
                .color(theme::text_strong()),
        )
        .wrap(),
    );
}

/// Body copy that always wraps inside the current column.
pub fn body(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font_body(13.5))
                .color(theme::muted()),
        )
        .wrap(),
    );
}

/// Small supporting copy for captions and metadata.
pub fn caption(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font_body(11.5))
                .color(theme::muted()),
        )
        .wrap(),
    );
}

/// Two-column label/value row. The value column is explicitly bounded so long
/// course names, URLs and hashes wrap instead of widening the card.
pub fn labelled(ui: &mut egui::Ui, label: &str, value: &str) {
    let width = ui.available_width().max(1.0);
    let label_width = (width * 0.34).clamp(68.0, 112.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(label_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_max_width(label_width);
                ui.add(
                    egui::Label::new(
                        RichText::new(label)
                            .font(theme::font_body(12.0))
                            .color(theme::muted()),
                    )
                    .wrap(),
                );
            },
        );
        let value_width = (width - label_width - 8.0).max(1.0);
        ui.allocate_ui_with_layout(
            Vec2::new(value_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_max_width(value_width);
                ui.add(
                    egui::Label::new(
                        RichText::new(value)
                            .font(theme::font_semi(13.5))
                            .color(theme::text_strong()),
                    )
                    .wrap(),
                );
            },
        );
    });
}

/// Compact metric tile used by GPA, attendance and balance summaries.
pub fn metric(ui: &mut egui::Ui, label: &str, value: &str, accent: Color32) {
    egui::Frame::new()
        .fill(accent.gamma_multiply(0.10))
        .corner_radius(CornerRadius::same(theme::RADIUS_CONTROL))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let label = ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(theme::font_body(11.0))
                        .color(theme::muted()),
                )
                .wrap(),
            );
            // Reserve two label lines so metric cards in one row keep the same
            // height even when a shorter label would otherwise fit on one.
            let line = ui
                .painter()
                .layout_no_wrap("Ag".to_owned(), theme::font_body(11.0), theme::muted())
                .size()
                .y;
            ui.add_space(2.0 + (2.0 * line - label.rect.height()).max(0.0));
            ui.add(
                egui::Label::new(
                    RichText::new(value)
                        .font(theme::font_bold(21.0))
                        .color(accent),
                )
                .truncate(),
            );
        });
}

/// Labelled progress bar. The value sits outside the fill so the label is
/// readable at every percentage instead of relying on contrast with the fill.
pub fn progress(ui: &mut egui::Ui, label: &str, value: f32, accent: Color32) {
    let value = value.clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(label)
                    .font(theme::font_body(12.0))
                    .color(theme::muted()),
            )
            .truncate(),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{:.1}%", value * 100.0))
                        .font(theme::font_semi(12.0))
                        .color(accent),
                )
                .truncate(),
            );
        });
    });
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(4), theme::primary_tint_deep());
    let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * value, rect.height()));
    ui.painter()
        .rect_filled(fill, CornerRadius::same(4), accent);
}

/// Circular attendance gauge. The arc length is the real percentage; the
/// centre text is its cardinally rounded percentage. A short tick marks the
/// 70% grade cap so the boundary is visible rather than implied.
pub fn ring_gauge(
    ui: &mut egui::Ui,
    percentage: f64,
    threshold: f64,
    accent: Color32,
    centre: &str,
    caption: &str,
) {
    let size = ui.available_width().clamp(140.0, 188.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let centre_pos = rect.center();
    let radius = size * 0.38;
    let stroke = (size * 0.075).clamp(9.0, 14.0);
    let fraction = (percentage / 100.0).clamp(0.0, 1.0) as f32;
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = std::f32::consts::TAU * fraction;
    let painter = ui.painter();

    painter.circle_stroke(
        centre_pos,
        radius,
        Stroke::new(stroke, theme::primary_tint_deep()),
    );
    if fraction > 0.0 {
        let segments = ((fraction * 96.0).ceil() as usize).max(2);
        let points: Vec<egui::Pos2> = (0..=segments)
            .map(|index| {
                let angle = start + sweep * index as f32 / segments as f32;
                centre_pos + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(stroke, accent)));
        let cap_start = centre_pos + egui::vec2(start.cos(), start.sin()) * radius;
        painter.circle_filled(cap_start, stroke / 2.0, accent);
    }

    // 70% cap marker, drawn across the track rather than as a second arc.
    let marker = (threshold / 100.0).clamp(0.0, 1.0) as f32;
    let angle = start + std::f32::consts::TAU * marker;
    let direction = egui::vec2(angle.cos(), angle.sin());
    painter.line_segment(
        [
            centre_pos + direction * (radius - stroke * 0.65),
            centre_pos + direction * (radius + stroke * 0.65),
        ],
        Stroke::new(2.0, theme::muted()),
    );

    painter.text(
        centre_pos - egui::vec2(0.0, 7.0),
        egui::Align2::CENTER_CENTER,
        centre,
        theme::font_bold(34.0),
        accent,
    );
    painter.text(
        centre_pos + egui::vec2(0.0, 22.0),
        egui::Align2::CENTER_CENTER,
        caption,
        theme::font_body(11.5),
        theme::muted(),
    );
}

/// Coloured callout with a title and body. Used by login mode notices and
/// other states that need more than one line of explanation.
pub fn callout(
    ui: &mut egui::Ui,
    icon_kind: Icon,
    title_text: &str,
    body_text: &str,
    tint: Color32,
    accent: Color32,
) {
    egui::Frame::new()
        .fill(tint)
        .stroke(Stroke::new(1.0, accent.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let width = ui.available_width();
            ui.horizontal_top(|ui| {
                icon(ui, icon_kind, 20.0, accent);
                let text_width = (width - 20.0 - 8.0).max(1.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(text_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(text_width);
                        ui.add(
                            egui::Label::new(
                                RichText::new(title_text)
                                    .font(theme::font_semi(14.0))
                                    .color(accent),
                            )
                            .wrap(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(body_text)
                                    .font(theme::font_body(12.0))
                                    .color(theme::text()),
                            )
                            .wrap(),
                        );
                    },
                );
            });
        });
    ui.add_space(6.0);
}

pub fn header(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    can_back: bool,
    refresh: bool,
) -> HeaderAction {
    let right = refresh.then_some((Icon::Refresh, "Refresh live data"));
    let (mut action, response) = header_impl(ui, title, subtitle, can_back, right);
    if response.is_some_and(|response| response.clicked()) {
        action = HeaderAction::Refresh;
    }
    action
}

/// Header variant with a 48pt vertical 3-dot button on the right. The returned
/// response is the menu button's click target, so a caller can attach an
/// `egui::Popup::menu(&response)` without guessing the painted rectangle.
pub fn header_menu(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    can_back: bool,
) -> (HeaderAction, Option<egui::Response>) {
    header_impl(
        ui,
        title,
        subtitle,
        can_back,
        Some((Icon::MoreVertical, "More")),
    )
}

/// Home greeting with a bordered notification button and an unread dot.
pub fn header_bell(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    can_back: bool,
    unread: usize,
) -> (HeaderAction, bool) {
    let total = ui.available_width().max(theme::TOUCH);
    let left = if can_back { theme::TOUCH + 8.0 } else { 0.0 };
    let text_width = (total - left - theme::TOUCH - 8.0).max(64.0);
    let title_galley = single_line(
        ui.painter(),
        title,
        theme::font_bold(20.0),
        theme::text_strong(),
        text_width,
    );
    let subtitle_galley = (!subtitle.is_empty()).then(|| {
        single_line(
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
    let (row, _) = ui.allocate_exact_size(Vec2::new(total, theme::TOUCH), Sense::hover());
    let text_y = row.center().y - text_height / 2.0;
    ui.painter().galley(
        egui::pos2(row.left() + left, text_y),
        title_galley,
        theme::text_strong(),
    );
    if let Some(galley) = subtitle_galley {
        ui.painter().galley(
            egui::pos2(row.left() + left, text_y + text_height - galley.size().y),
            galley,
            theme::muted(),
        );
    }

    let rect = Rect::from_center_size(
        egui::pos2(row.right() - theme::TOUCH / 2.0, row.center().y),
        Vec2::splat(theme::TOUCH),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with(("header_bell", title)),
        Sense::click(),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_CONTROL),
        if response.hovered() {
            theme::primary_tint()
        } else {
            theme::surface()
        },
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CONTROL),
        Stroke::new(1.0, theme::divider()),
        StrokeKind::Inside,
    );
    paint_icon(
        ui.painter(),
        rect.shrink(13.0),
        Icon::Bell,
        theme::primary_text(),
        1.8,
    );
    if unread > 0 {
        let center = egui::pos2(rect.right() - 10.0, rect.top() + 10.0);
        ui.painter().circle_filled(center, 6.0, theme::surface());
        ui.painter().circle_filled(center, 4.5, theme::danger());
    }
    ui.add_space(14.0);
    (
        HeaderAction::None,
        response.on_hover_text("Notifications").clicked(),
    )
}

/// Lay the header out from one explicit row rect. Both the painted icon and
/// its `Sense::click` target use the same 48pt square, so a nested
/// left-to-right / right-to-left layout can never move the hit area away from
/// the visible control.
fn header_impl(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    can_back: bool,
    right: Option<(Icon, &str)>,
) -> (HeaderAction, Option<egui::Response>) {
    const GAP: f32 = 8.0;
    let total = ui.available_width().max(theme::TOUCH);
    let back_width = if can_back { theme::TOUCH } else { 0.0 };
    let right_width = if right.is_some() { theme::TOUCH } else { 0.0 };
    let left = if can_back { back_width + GAP } else { 0.0 };
    let reserved = if right.is_some() {
        right_width + GAP
    } else {
        0.0
    };
    let title_width = (total - left - reserved).max(64.0);

    let painter = ui.painter();
    let title_galley = single_line(
        painter,
        title,
        theme::font_bold(30.0),
        theme::text_strong(),
        title_width,
    );
    let subtitle_galley = if subtitle.is_empty() {
        None
    } else {
        Some(single_line(
            painter,
            subtitle,
            theme::font_body(13.0),
            theme::muted(),
            title_width,
        ))
    };
    let text_height = title_galley.size().y
        + subtitle_galley
            .as_ref()
            .map_or(0.0, |galley| 2.0 + galley.size().y);
    let height = text_height.max(theme::TOUCH);

    let (row, _) = ui.allocate_exact_size(Vec2::new(total, height), Sense::hover());
    let mut action = HeaderAction::None;
    let mut right_response = None;

    if can_back {
        let rect = Rect::from_center_size(
            egui::pos2(row.left() + theme::TOUCH / 2.0, row.center().y),
            Vec2::splat(theme::TOUCH),
        );
        let response = ui.interact(
            rect,
            ui.scope_id().with(("header_back", title)),
            Sense::click(),
        );
        paint_header_button(
            ui.painter(),
            rect,
            Icon::Back,
            response.hovered() || response.has_focus(),
        );
        if response.on_hover_text("Back").clicked() {
            action = HeaderAction::Back;
        }
    }

    let text_x = row.left() + left;
    // Without header buttons the title is top-aligned, so a title-only page
    // heading sits at the same height as headings that carry a subtitle.
    let text_y = if can_back || right.is_some() {
        row.center().y - text_height / 2.0
    } else {
        row.top()
    };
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

    if let Some((icon_kind, tooltip)) = right {
        let rect = Rect::from_center_size(
            egui::pos2(row.right() - theme::TOUCH / 2.0, row.center().y),
            Vec2::splat(theme::TOUCH),
        );
        let response = ui.interact(
            rect,
            ui.scope_id().with(("header_right", title)),
            Sense::click(),
        );
        paint_header_button(
            ui.painter(),
            rect,
            icon_kind,
            response.hovered() || response.has_focus(),
        );
        right_response = Some(response.on_hover_text(tooltip));
    }

    ui.add_space(4.0);
    (action, right_response)
}

#[cfg(test)]
fn header_inner(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    can_back: bool,
    refresh: bool,
) -> (HeaderAction, Option<Rect>) {
    let right = refresh.then_some((Icon::Refresh, "Refresh live data"));
    let (mut action, response) = header_impl(ui, title, subtitle, can_back, right);
    let rect = response.as_ref().map(|response| response.rect);
    if response.is_some_and(|response| response.clicked()) {
        action = HeaderAction::Refresh;
    }
    (action, rect)
}

fn paint_header_button(painter: &egui::Painter, rect: Rect, icon: Icon, highlighted: bool) {
    painter.rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_CONTROL),
        if highlighted {
            theme::primary_tint()
        } else {
            theme::surface()
        },
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_CONTROL),
        Stroke::new(1.0, theme::divider()),
        StrokeKind::Inside,
    );
    paint_icon(painter, rect.shrink(12.0), icon, theme::primary_text(), 1.8);
}

/// Draw a 20-ish point icon in `rect`. Icons are painted with strokes so they
/// inherit the surrounding colour and remain crisp at any display scale.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32, width: f32) {
    let side = rect.width().min(rect.height());
    let r = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let p = |x: f32, y: f32| egui::pos2(r.left() + x * r.width(), r.top() + y * r.height());
    let stroke = Stroke::new(width, color);
    match icon {
        Icon::Home => {
            painter.add(egui::Shape::line(
                vec![
                    p(0.50, 0.12),
                    p(0.90, 0.45),
                    p(0.90, 0.88),
                    p(0.10, 0.88),
                    p(0.10, 0.45),
                    p(0.50, 0.12),
                ],
                stroke,
            ));
            painter.rect_stroke(
                Rect::from_min_max(p(0.38, 0.57), p(0.62, 0.88)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Inside,
            );
        }
        Icon::Calendar => {
            painter.rect_stroke(
                Rect::from_min_max(p(0.14, 0.22), p(0.86, 0.86)),
                CornerRadius::same(2),
                stroke,
                StrokeKind::Inside,
            );
            painter.line_segment([p(0.14, 0.40), p(0.86, 0.40)], stroke);
            painter.line_segment([p(0.33, 0.12), p(0.33, 0.28)], stroke);
            painter.line_segment([p(0.67, 0.12), p(0.67, 0.28)], stroke);
            for (x, y) in [(0.32, 0.56), (0.50, 0.56), (0.68, 0.56), (0.32, 0.72)] {
                painter.circle_filled(p(x, y), width * 0.9, color);
            }
        }
        Icon::Grid => {
            let size = r.width() * 0.28;
            for (x, y) in [(0.14, 0.14), (0.58, 0.14), (0.14, 0.58), (0.58, 0.58)] {
                painter.rect_stroke(
                    Rect::from_min_size(p(x, y), Vec2::splat(size)),
                    CornerRadius::same(2),
                    stroke,
                    StrokeKind::Inside,
                );
            }
        }
        Icon::Bell => {
            painter.add(egui::Shape::line(
                vec![
                    p(0.50, 0.14),
                    p(0.72, 0.26),
                    p(0.81, 0.50),
                    p(0.84, 0.68),
                    p(0.16, 0.68),
                    p(0.19, 0.50),
                    p(0.28, 0.26),
                    p(0.50, 0.14),
                ],
                stroke,
            ));
            painter.line_segment([p(0.46, 0.10), p(0.54, 0.10)], stroke);
            painter.add(egui::Shape::line(
                vec![p(0.38, 0.78), p(0.50, 0.90), p(0.62, 0.78)],
                stroke,
            ));
        }
        Icon::More => {
            for x in [0.25, 0.50, 0.75] {
                painter.circle_filled(p(x, 0.50), width * 1.35, color);
            }
        }
        Icon::MoreVertical => {
            for y in [0.25, 0.50, 0.75] {
                painter.circle_filled(p(0.50, y), width * 1.35, color);
            }
        }
        Icon::Scan => {
            // Viewfinder corners around three QR modules.
            let corner = 0.22;
            let inset = 0.12;
            for (x, y, dx, dy) in [
                (inset, inset, 1.0, 1.0),
                (1.0 - inset, inset, -1.0, 1.0),
                (inset, 1.0 - inset, 1.0, -1.0),
                (1.0 - inset, 1.0 - inset, -1.0, -1.0),
            ] {
                painter.line_segment([p(x, y), p(x + corner * dx, y)], stroke);
                painter.line_segment([p(x, y), p(x, y + corner * dy)], stroke);
            }
            for (x, y) in [(0.36, 0.36), (0.55, 0.36), (0.36, 0.55)] {
                painter.rect_filled(
                    Rect::from_min_size(p(x, y), Vec2::splat(r.width() * 0.10)),
                    CornerRadius::same(1),
                    color,
                );
            }
        }
        Icon::Refresh => {
            let center = r.center();
            let radius = r.width() * 0.32;
            let start = -std::f32::consts::FRAC_PI_2 + 0.55;
            let end = start + std::f32::consts::PI * 1.35;
            let points = (0..22)
                .map(|index| {
                    let t = index as f32 / 21.0;
                    let angle = start + (end - start) * t;
                    center + Vec2::new(angle.cos(), angle.sin()) * radius
                })
                .collect::<Vec<_>>();
            painter.add(egui::Shape::line(points, stroke));
            let tip = center + Vec2::new((end - 0.18).cos() * radius, (end - 0.18).sin() * radius);
            painter.line_segment([tip, tip + Vec2::new(-r.width() * 0.17, 0.0)], stroke);
            painter.line_segment([tip, tip + Vec2::new(0.0, r.height() * 0.17)], stroke);
        }
        Icon::Back => {
            painter.add(egui::Shape::line(
                vec![p(0.62, 0.18), p(0.34, 0.50), p(0.62, 0.82)],
                stroke,
            ));
        }
        Icon::ChevronRight => {
            painter.add(egui::Shape::line(
                vec![p(0.38, 0.20), p(0.64, 0.50), p(0.38, 0.80)],
                stroke,
            ));
        }
        Icon::Document => {
            painter.add(egui::Shape::line(
                vec![
                    p(0.22, 0.10),
                    p(0.62, 0.10),
                    p(0.80, 0.30),
                    p(0.80, 0.90),
                    p(0.22, 0.90),
                    p(0.22, 0.10),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![p(0.62, 0.10), p(0.62, 0.32), p(0.80, 0.32)],
                stroke,
            ));
            for y in [0.52, 0.66, 0.80] {
                painter.line_segment([p(0.34, y), p(0.68, y)], stroke);
            }
        }
        Icon::Wallet => {
            painter.rect_stroke(
                Rect::from_min_max(p(0.10, 0.26), p(0.90, 0.82)),
                CornerRadius::same(3),
                stroke,
                StrokeKind::Inside,
            );
            painter.line_segment([p(0.10, 0.40), p(0.90, 0.40)], stroke);
            painter.circle_filled(p(0.72, 0.60), width * 1.15, color);
            painter.line_segment([p(0.18, 0.26), p(0.68, 0.14)], stroke);
        }
        Icon::Info => {
            painter.circle_stroke(r.center(), r.width() * 0.36, stroke);
            painter.circle_filled(p(0.50, 0.33), width * 1.2, color);
            painter.line_segment([p(0.50, 0.47), p(0.50, 0.70)], stroke);
        }
        Icon::Person => {
            painter.circle_stroke(p(0.50, 0.30), r.width() * 0.17, stroke);
            painter.add(egui::Shape::line(
                vec![
                    p(0.18, 0.86),
                    p(0.24, 0.66),
                    p(0.50, 0.56),
                    p(0.76, 0.66),
                    p(0.82, 0.86),
                ],
                stroke,
            ));
        }
        Icon::Lock => {
            painter.rect_stroke(
                Rect::from_min_max(p(0.20, 0.44), p(0.80, 0.88)),
                CornerRadius::same(3),
                stroke,
                StrokeKind::Inside,
            );
            painter.add(egui::Shape::line(
                vec![
                    p(0.32, 0.44),
                    p(0.32, 0.28),
                    p(0.40, 0.16),
                    p(0.60, 0.16),
                    p(0.68, 0.28),
                    p(0.68, 0.44),
                ],
                stroke,
            ));
            painter.circle_filled(p(0.50, 0.65), width * 1.1, color);
        }
        Icon::Gear => {
            let center = r.center();
            let outer = r.width() * 0.30;
            let inner = r.width() * 0.15;
            painter.circle_stroke(center, outer, stroke);
            painter.circle_stroke(center, inner, stroke);
            for index in 0..8 {
                let angle = std::f32::consts::TAU * index as f32 / 8.0;
                let direction = Vec2::new(angle.cos(), angle.sin());
                painter.line_segment(
                    [
                        center + direction * (outer - 1.0),
                        center + direction * (outer + 3.0),
                    ],
                    stroke,
                );
            }
        }
    }
}

pub fn icon(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui.painter(), rect, icon, color, 1.8);
}

pub fn icon_button(ui: &mut egui::Ui, icon: Icon, tooltip: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(theme::TOUCH), Sense::click());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect.shrink(2.0),
            CornerRadius::same(theme::RADIUS_CONTROL),
            theme::primary_tint(),
        );
    }
    paint_icon(
        ui.painter(),
        rect.shrink(11.0),
        icon,
        theme::primary_text(),
        2.0,
    );
    response.on_hover_text(tooltip).clicked()
}

/// Label-and-switch row. The whole row label and the switch are tappable, with
/// a switch-sized visual inside a full touch target.
pub fn toggle(ui: &mut egui::Ui, label: &str, value: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let label_response = ui
            .add(
                egui::Label::new(
                    RichText::new(label)
                        .font(theme::font_semi(13.5))
                        .color(theme::text_strong()),
                )
                .sense(Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            changed = switch(ui, value);
        });
        if label_response.clicked() {
            *value = !*value;
            changed = true;
        }
    });
    changed
}

fn switch(ui: &mut egui::Ui, value: &mut bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(46.0, theme::TOUCH), Sense::click());
    let track = Rect::from_center_size(rect.center(), Vec2::new(46.0, 28.0));
    let progress = ui.ctx().animate_bool(response.id, *value);
    let fill = if *value {
        theme::primary()
    } else {
        theme::divider()
    };
    ui.painter()
        .rect_filled(track, CornerRadius::same(14), fill);
    let radius = 11.0;
    let left = track.left() + radius + 3.0;
    let right = track.right() - radius - 3.0;
    let knob_x = left + (right - left) * progress;
    ui.painter().circle_filled(
        egui::pos2(knob_x, track.center().y),
        radius,
        theme::on_primary(),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            track.expand(2.0),
            CornerRadius::same(16),
            Stroke::new(1.5, theme::primary()),
            StrokeKind::Outside,
        );
    }
    let mut response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
        true
    } else {
        false
    }
}

/// Tinted vector-icon tile used at the start of card headings and detail rows.
pub fn icon_tile(ui: &mut egui::Ui, icon_kind: Icon, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_CONTROL),
        theme::primary_tint(),
    );
    paint_icon(
        ui.painter(),
        rect.shrink(size * 0.24),
        icon_kind,
        theme::primary_text(),
        1.8,
    );
}

/// Consistent card title with an icon tile, strong heading and optional subtitle.
pub fn card_heading(ui: &mut egui::Ui, icon_kind: Icon, title_text: &str, subtitle: &str) {
    const TILE: f32 = 44.0;
    let width = ui.available_width();
    ui.horizontal_top(|ui| {
        icon_tile(ui, icon_kind, TILE);
        let text_width = (width - TILE - 8.0).max(1.0);
        ui.allocate_ui_with_layout(
            Vec2::new(text_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_max_width(text_width);
                ui.add(
                    egui::Label::new(
                        RichText::new(title_text)
                            .font(theme::font_semi(16.0))
                            .color(theme::text_strong()),
                    )
                    .wrap(),
                );
                if !subtitle.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(subtitle)
                                .font(theme::font_body(12.0))
                                .color(theme::muted()),
                        )
                        .wrap(),
                    );
                }
            },
        );
    });
}

pub fn pill(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::font_semi(11.5), fg);
    let size = Vec2::new(galley.size().x + 20.0, 26.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_PILL), bg);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
}

pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    theme::card()
        .show(ui, |ui| {
            // Frames otherwise shrink-wrap their contents on wide displays,
            // which makes a list look ragged next to full-width controls.
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Card whose whole surface is one large click target. The card keeps the
/// normal surface and adds a hover outline so a row looks interactive before
/// the tap lands.
pub fn clickable_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> bool {
    let response = theme::card()
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(theme::TOUCH);
            add(ui);
        })
        .response
        .interact(Sense::click());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            CornerRadius::same(theme::RADIUS_CARD),
            Stroke::new(1.5, theme::primary()),
            StrokeKind::Inside,
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Shared dismissible modal. Uses `egui::Modal` so the backdrop blocks the
/// screen behind it and a backdrop tap or Escape closes it. There is no title
/// bar and no close X; screens render their own heading inside the body.
/// Returns the content result and whether the modal should close.
pub fn modal<R>(
    ctx: &egui::Context,
    id: impl std::hash::Hash + std::fmt::Debug,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool) {
    let screen = ctx.content_rect();
    let width = (screen.width() - 56.0).clamp(240.0, 388.0);
    // The IME overlays the native window on Android 15+, so egui's screen rect
    // does not shrink when the keyboard opens. Lift the modal by half the live
    // inset and cap its body to the remaining height, keeping every field
    // reachable above the keyboard.
    let keyboard = (apprewrite_platform::ime_inset() as f32 / ctx.pixels_per_point()).max(0.0);
    let body_max = (screen.height() - keyboard - 180.0).clamp(80.0, 640.0);
    let modal_id = egui::Id::unique(("apprewrite_modal", id));
    let area = egui::Modal::default_area(modal_id)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::new(0.0, -keyboard / 2.0));
    // A drag that starts on a non-text control must not surrender the editor
    // focus: that would hide the IME mid-scroll. Tapping another text field
    // still moves focus normally, and the IME back action still closes it.
    ctx.options_mut(|options| {
        options.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never;
    });
    let response = egui::Modal::new(modal_id)
        .area(area)
        .frame(theme::card())
        .show(ctx, |ui| {
            ui.set_width(width);
            // Once the form fits, disable drag scrolling entirely. Otherwise a
            // downward pull at the top bounces the modal against an edge even
            // though there is nothing left to reveal.
            let height_key = modal_id.with("content_height");
            let content_height = ctx.data(|data| data.get_temp::<f32>(height_key));
            let fits = content_height.is_some_and(|height| height <= body_max + 1.0);
            let mut scroll = egui::ScrollArea::vertical()
                .max_height(body_max)
                .auto_shrink([false, true]);
            if fits {
                scroll = scroll.scroll_source(egui::scroll_area::ScrollSource {
                    drag: egui::scroll_area::DragScroll::Never,
                    ..Default::default()
                });
            }
            let output = scroll.show(ui, add);
            ctx.data_mut(|data| data.insert_temp(height_key, output.content_size.y));
            output.inner
        });
    ctx.options_mut(|options| {
        options.input_options.surrender_focus_on = egui::SurrenderFocusOn::default();
    });
    let dismiss = response.should_close();
    (response.inner, dismiss)
}

/// Keep the soft keyboard steady while a focused text field is scrolled out
/// of view. egui only reports IME output for a `TextEdit` inside the clip
/// rect, so a fling past the scroll edge drops it and egui-winit hides the
/// keyboard. While the same widget still holds focus, re-emit its last IME
/// output. Call once per pass, after every widget has been laid out.
pub fn keep_ime_while_clipped(ctx: &egui::Context) {
    let key = egui::Id::unique("apprewrite_last_ime");
    let focused = ctx.memory(|memory| memory.focused());
    let current = ctx.output(|output| output.ime);
    match (focused, current) {
        (Some(id), Some(ime)) => {
            ctx.data_mut(|data| data.insert_temp(key, (id, ime)));
        }
        (Some(id), None) => {
            let last = ctx.data(|data| data.get_temp::<(egui::Id, egui::output::IMEOutput)>(key));
            if let Some((owner, ime)) = last
                && owner == id
            {
                ctx.output_mut(|output| {
                    output.ime = Some(egui::output::IMEOutput {
                        should_interrupt_composition: false,
                        ..ime
                    });
                });
            }
        }
        (None, _) => {
            ctx.data_mut(|data| data.remove::<(egui::Id, egui::output::IMEOutput)>(key));
        }
    }
}

/// Decoded barcode image plus its lazily created textures. PNG bytes are the
/// source of truth (persisted by `storage`); decoded pixels and textures are
/// built once, never per frame.
#[derive(Default)]
pub struct BarcodeCache {
    pub png: Option<Vec<u8>>,
    pub revealed: bool,
    pub full: Option<egui::TextureHandle>,
    pub mosaic: Option<egui::TextureHandle>,
    image: Option<egui::ColorImage>,
}

impl BarcodeCache {
    /// Replace the cached barcode. Invalid image bytes are discarded and the
    /// cache is left empty rather than rendering a broken texture.
    pub fn set_png(&mut self, png: Option<Vec<u8>>) -> bool {
        self.full = None;
        self.mosaic = None;
        self.image = None;
        self.png = None;
        if let Some(image) = png.as_deref().and_then(decode_color_image) {
            self.image = Some(image);
            self.png = png;
            true
        } else {
            false
        }
    }

    pub fn has_image(&self) -> bool {
        self.image.is_some()
    }

    pub fn image_size(&self) -> Option<[usize; 2]> {
        self.image.as_ref().map(|image| image.size)
    }

    pub fn toggle_reveal(&mut self) {
        self.revealed = !self.revealed;
    }

    fn ensure_textures(&mut self, ctx: &egui::Context) {
        if self.full.is_some() && self.mosaic.is_some() {
            return;
        }
        let Some(image) = &self.image else {
            return;
        };
        let [width, height] = image.size;
        self.full = Some(ctx.load_texture(
            format!("student_barcode_full_{width}x{height}"),
            image.clone(),
            egui::TextureOptions::LINEAR,
        ));
        self.mosaic = Some(ctx.load_texture(
            format!("student_barcode_mosaic_{width}x{height}"),
            mosaic_image(image, MOSAIC_BLOCK),
            egui::TextureOptions::NEAREST,
        ));
    }
}

/// Mosaic block size. Eight source pixels keeps a 152x48 barcode unreadable
/// at roughly 19x6 blocks while preserving the card shape.
const MOSAIC_BLOCK: usize = 8;

fn decode_color_image(bytes: &[u8]) -> Option<egui::ColorImage> {
    let rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    ))
}

/// Average each `block` x `block` source block into one opaque cell. Averaging
/// (rather than sampling one pixel) keeps a mosaic even when the barcode has
/// thin alternating bars.
pub fn mosaic_image(image: &egui::ColorImage, block: usize) -> egui::ColorImage {
    let block = block.max(1);
    let [width, height] = image.size;
    let out_width = width.div_ceil(block).max(1);
    let out_height = height.div_ceil(block).max(1);
    let mut pixels = Vec::with_capacity(out_width * out_height * 4);
    for cell_y in 0..out_height {
        for cell_x in 0..out_width {
            let mut sums = [0u64; 4];
            let mut count = 0u64;
            let y_end = ((cell_y + 1) * block).min(height);
            let x_end = ((cell_x + 1) * block).min(width);
            for y in (cell_y * block)..y_end {
                for x in (cell_x * block)..x_end {
                    let pixel = image.pixels[y * width + x];
                    sums[0] += u64::from(pixel.r());
                    sums[1] += u64::from(pixel.g());
                    sums[2] += u64::from(pixel.b());
                    sums[3] += u64::from(pixel.a());
                    count += 1;
                }
            }
            let count = count.max(1);
            pixels.push((sums[0] / count) as u8);
            pixels.push((sums[1] / count) as u8);
            pixels.push((sums[2] / count) as u8);
            pixels.push((sums[3] / count) as u8);
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([out_width, out_height], &pixels)
}

/// Barcode display size for the card: the full width, with the height of a
/// centered horizontal half. Bars keep their full width scale; only the top and
/// bottom are cropped. The height floor keeps very short crops tappable.
fn barcode_display_size(available_width: f32, [image_width, image_height]: [usize; 2]) -> Vec2 {
    let width = available_width.max(1.0);
    let height = (width * (image_height as f32 / 2.0) / image_width.max(1) as f32).max(24.0);
    Vec2::new(width, height)
}

/// Source rectangle for the visible horizontal half of the barcode. The full
/// width is kept and the middle 50% of the height is shown.
fn barcode_uv() -> Rect {
    Rect::from_min_max(egui::pos2(0.0, 0.25), egui::pos2(1.0, 0.75))
}

/// Draw the cached barcode card. When `allow_reveal` is true the mosaic is the
/// default and a tap toggles the full image; otherwise the full image is always
/// shown (More/eCard). Returns whether the image area was tapped.
pub fn barcode_card(
    ui: &mut egui::Ui,
    cache: &mut BarcodeCache,
    allow_reveal: bool,
    label: &str,
) -> bool {
    cache.ensure_textures(ui.ctx());
    let Some([width, height]) = cache.image_size() else {
        return false;
    };
    let (Some(full), Some(mosaic)) = (cache.full.clone(), cache.mosaic.clone()) else {
        return false;
    };
    let revealed = cache.revealed;
    let show_full = !allow_reveal || revealed;
    let mut clicked = false;
    let frame = if allow_reveal {
        egui::Frame::new()
            .fill(theme::surface())
            .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
            .stroke(Stroke::new(1.0, theme::divider()))
            .shadow(theme::soft_shadow())
            .inner_margin(egui::Margin::symmetric(14, 10))
    } else {
        theme::card()
    };
    frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        if !label.is_empty() {
            ui.label(
                RichText::new(label)
                    .font(theme::font_body(11.5))
                    .color(theme::muted()),
            );
            ui.add_space(6.0);
        }
        let available = ui.available_width().max(1.0);
        let mut image_size = barcode_display_size(available, [width, height]);
        if allow_reveal {
            image_size.y = image_size.y.min(44.0);
        }
        // The full-width row keeps the tap target generous while the visible
        // horizontal half stays centered at full bar width.
        let (row, response) =
            ui.allocate_exact_size(Vec2::new(available, image_size.y), Sense::click());
        let rect = Rect::from_center_size(row.center(), image_size);
        let texture = if show_full { &full } else { &mosaic };
        ui.painter()
            .image(texture.id(), rect, barcode_uv(), Color32::WHITE);
        if allow_reveal {
            clicked = response.clicked();
            // The revealed barcode must stay fully visible: no hint box covers
            // the bars. The image row remains tappable to hide it again.
            if !revealed {
                let galley = ui.painter().layout_no_wrap(
                    "Tap to show barcode".to_owned(),
                    theme::font_semi(13.0),
                    theme::text_strong(),
                );
                let hint_rect =
                    Rect::from_center_size(row.center(), Vec2::new(galley.size().x + 28.0, 30.0));
                ui.painter()
                    .rect_filled(hint_rect, CornerRadius::same(6), theme::background());
                ui.painter().galley(
                    hint_rect.center() - galley.size() / 2.0,
                    galley,
                    theme::text_strong(),
                );
            }
        }
    });
    if clicked {
        cache.toggle_reveal();
    }
    clicked
}

pub fn error_banner(ui: &mut egui::Ui, error: Option<&UiError>) {
    if let Some(err) = error {
        egui::Frame::new()
            .fill(theme::danger().gamma_multiply(0.08))
            .stroke(Stroke::new(1.0, theme::danger().gamma_multiply(0.45)))
            .corner_radius(CornerRadius::same(theme::RADIUS_CONTROL))
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let width = ui.available_width();
                ui.horizontal_top(|ui| {
                    icon(ui, Icon::Info, 20.0, theme::danger());
                    let text_width = (width - 20.0 - 8.0).max(1.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(text_width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_max_width(text_width);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{} error", err.kind.label()))
                                        .font(theme::font_semi(14.0))
                                        .color(theme::danger()),
                                )
                                .wrap(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&err.message)
                                        .font(theme::font_body(12.5))
                                        .color(theme::text()),
                                )
                                .wrap(),
                            );
                        },
                    );
                });
            });
        ui.add_space(8.0);
    }
}

pub fn notice(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(theme::info().gamma_multiply(0.07))
        .stroke(Stroke::new(1.0, theme::info().gamma_multiply(0.30)))
        .corner_radius(CornerRadius::same(theme::RADIUS_CONTROL))
        .inner_margin(egui::Margin::symmetric(13, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let width = ui.available_width();
            ui.horizontal_top(|ui| {
                icon(ui, Icon::Info, 18.0, theme::info());
                let text_width = (width - 18.0 - 8.0).max(1.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(text_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(text_width);
                        ui.add(
                            egui::Label::new(
                                RichText::new(text)
                                    .font(theme::font_body(12.5))
                                    .color(theme::text()),
                            )
                            .wrap(),
                        );
                    },
                );
            });
        });
    ui.add_space(6.0);
}

pub fn status(ui: &mut egui::Ui, text: &str) {
    if text.is_empty() {
        return;
    }
    ui.label(RichText::new(text).size(12.0).color(theme::muted()));
}

pub fn empty(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(theme::surface_alt())
        .stroke(Stroke::new(1.0, theme::divider()))
        .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
        .inner_margin(egui::Margin::symmetric(18, 18))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.vertical_centered(|ui| {
                icon(ui, Icon::Info, 28.0, theme::muted());
                ui.add_space(6.0);
                ui.label(
                    RichText::new(text)
                        .size(13.5)
                        .color(theme::muted())
                        .family(FontFamily::Proportional),
                );
            });
        });
    ui.add_space(4.0);
}

/// Five equal tab items. The caller sets item spacing to zero, so the slots
/// divide the frame's inner width exactly instead of leaving an unused gap.
fn nav_slot_width(available: f32) -> f32 {
    (available / 5.0).max(1.0)
}

pub fn nav_height() -> f32 {
    theme::NAV_HEIGHT + 24.0
}

pub fn nav(ui: &mut egui::Ui, active: &Screen, unread: usize) -> Option<NavAction> {
    let items: [(Icon, &str, Screen); 5] = [
        (Icon::Home, "Home", Screen::Home),
        (Icon::Calendar, "Timetable", Screen::Timetable),
        (Icon::Grid, "Modules", Screen::Modules),
        (Icon::Scan, "Scan", Screen::Attendance),
        (Icon::More, "More", Screen::More),
    ];
    let wide = ui.available_width() >= 760.0;
    let mut next = None;
    let frame = egui::Frame::new()
        .fill(theme::surface())
        .corner_radius(CornerRadius::same(24))
        .stroke(Stroke::new(1.0, theme::divider()))
        .shadow(theme::soft_shadow())
        .inner_margin(egui::Margin::symmetric(6, 6));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let slot = nav_slot_width(ui.available_width());
        let height = if wide { 52.0 } else { 56.0 };
        ui.horizontal(|ui| {
            for (icon, label, screen) in items {
                let selected = screen == *active
                    || (screen == Screen::Modules && matches!(active, Screen::ModuleClasses(_)));
                let badge = if screen == Screen::More { unread } else { 0 };
                if nav_item(ui, icon, label, slot, height, selected, badge) {
                    next = Some(if screen == Screen::Attendance {
                        NavAction::ScanAttendance
                    } else {
                        NavAction::Screen(screen)
                    });
                }
            }
        });
    });
    next
}

fn nav_item(
    ui: &mut egui::Ui,
    icon_kind: Icon,
    label: &str,
    width: f32,
    height: f32,
    selected: bool,
    badge: usize,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let fill = if selected {
        theme::primary_tint()
    } else if response.hovered() {
        theme::surface_alt()
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(
            rect.shrink2(Vec2::new(3.0, 1.0)),
            CornerRadius::same(16),
            fill,
        );
    }
    let color = if selected {
        theme::accent()
    } else {
        theme::muted()
    };
    let icon_rect = Rect::from_center_size(
        egui::pos2(rect.center().x, rect.top() + 21.0),
        Vec2::splat(22.0),
    );
    paint_icon(ui.painter(), icon_rect, icon_kind, color, 1.8);
    if badge > 0 {
        let text = if badge > 9 {
            "9+".to_owned()
        } else {
            badge.to_string()
        };
        let badge_color = theme::text_on(theme::danger());
        let galley = ui.painter().layout_no_wrap(
            text,
            FontId::new(9.5, FontFamily::Proportional),
            badge_color,
        );
        let center = egui::pos2(icon_rect.right() - 1.0, icon_rect.top() + 2.0);
        let radius = (galley.size().x / 2.0 + 4.0).max(7.0);
        ui.painter().circle_filled(center, radius, theme::danger());
        ui.painter()
            .galley(center - galley.size() / 2.0, galley, badge_color);
    }
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::font_semi(10.5), color);
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(2.0, 0.0)))
        .galley(
            egui::pos2(
                rect.center().x - galley.size().x / 2.0,
                rect.bottom() - 18.0,
            ),
            galley,
            color,
        );
    response.clicked()
}

/// Segmented control for filter tabs. Returns the newly selected index.
pub fn segmented(ui: &mut egui::Ui, labels: &[&str], selected: usize) -> Option<usize> {
    if labels.is_empty() {
        return None;
    }
    let gap = 6.0;
    let width = ui.available_width();
    let slot =
        ((width - gap * (labels.len().saturating_sub(1) as f32)) / labels.len() as f32).max(44.0);
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (index, label) in labels.iter().enumerate() {
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(slot, theme::TOUCH), Sense::click());
            let active = index == selected;
            let fill = if active {
                theme::primary()
            } else if response.hovered() {
                theme::primary_tint()
            } else {
                theme::surface()
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme::RADIUS_CONTROL), fill);
            if !active {
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(theme::RADIUS_CONTROL),
                    Stroke::new(1.0, theme::divider()),
                    StrokeKind::Inside,
                );
            }
            let color = if active {
                theme::on_primary()
            } else {
                theme::primary_text()
            };
            let galley =
                ui.painter()
                    .layout_no_wrap((*label).to_owned(), theme::font_semi(13.0), color);
            ui.painter()
                .galley(rect.center() - galley.size() / 2.0, galley, color);
            if response.clicked() {
                picked = Some(index);
            }
        }
    });
    picked
}

/// Full-width, fully clickable feature row used by More and settings screens.
pub fn list_row(ui: &mut egui::Ui, icon_kind: Icon, title_text: &str, subtitle: &str) -> bool {
    list_row_with_badge(ui, icon_kind, title_text, subtitle, 0)
}

/// Feature row with an optional unread/action badge.
pub fn list_row_with_badge(
    ui: &mut egui::Ui,
    icon_kind: Icon,
    title_text: &str,
    subtitle: &str,
    badge: usize,
) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 72.0), Sense::click());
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
    let icon_rect = Rect::from_min_size(rect.min + Vec2::new(14.0, 18.0), Vec2::splat(36.0));
    ui.painter()
        .rect_filled(icon_rect, CornerRadius::same(12), theme::primary_tint());
    paint_icon(
        ui.painter(),
        icon_rect.shrink(9.0),
        icon_kind,
        theme::primary_text(),
        1.8,
    );
    let badge_width = if badge > 0 { 42.0 } else { 0.0 };
    let text_x = icon_rect.right() + 12.0;
    let text_width = (rect.right() - text_x - 38.0 - badge_width).max(40.0);
    let title_galley = single_line(
        ui.painter(),
        title_text,
        theme::font_semi(15.0),
        theme::text_strong(),
        text_width,
    );
    let title_height = title_galley.size().y;
    let y = rect.center().y - title_height / 2.0 - if subtitle.is_empty() { 0.0 } else { 8.0 };
    ui.painter()
        .galley(egui::pos2(text_x, y), title_galley, theme::text_strong());
    if !subtitle.is_empty() {
        let subtitle_galley = single_line(
            ui.painter(),
            subtitle,
            theme::font_body(12.0),
            theme::muted(),
            text_width,
        );
        ui.painter().galley(
            egui::pos2(text_x, y + title_height + 2.0),
            subtitle_galley,
            theme::muted(),
        );
    }
    if badge > 0 {
        let label = if badge > 9 {
            "9+".to_owned()
        } else {
            badge.to_string()
        };
        let badge_color = theme::text_on(theme::danger());
        let galley = ui.painter().layout_no_wrap(
            label,
            FontId::new(10.0, FontFamily::Proportional),
            badge_color,
        );
        let center = egui::pos2(rect.right() - 34.0, rect.center().y);
        let radius = (galley.size().x / 2.0 + 5.0).max(8.0);
        ui.painter().circle_filled(center, radius, theme::danger());
        ui.painter()
            .galley(center - galley.size() / 2.0, galley, badge_color);
    }
    paint_icon(
        ui.painter(),
        Rect::from_center_size(
            egui::pos2(rect.right() - 14.0, rect.center().y),
            Vec2::splat(18.0),
        ),
        Icon::ChevronRight,
        theme::muted(),
        1.8,
    );
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_dot_expands_to_the_edge_before_restarting() {
        let start = PullRefresh::refresh_dot(0.0);
        let mid = PullRefresh::refresh_dot(0.6);
        let full = PullRefresh::refresh_dot(1.06);
        let end = PullRefresh::refresh_dot(1.19);
        assert!(start.0 < mid.0 && mid.0 < end.0);
        assert_eq!(full.0, 1.0);
        assert!(full.1 > 0.95);
        assert!(end.1 < mid.1, "fade the outer edge before restarting");
        assert_eq!(PullRefresh::refresh_dot(1.2), start);
    }

    #[test]
    fn refresh_indicator_paints_only_concentric_circles() {
        fn circles_at(time: f64, reduce_motion: bool) -> [f32; 3] {
            let ctx = egui::Context::default();
            let pull = PullRefresh {
                settle: Some(PullSettle {
                    start: 0.0,
                    y: PullRefresh::REST_Y,
                    velocity: 0.0,
                    progress: 1.0,
                    phase: PullPhase::Refreshing,
                }),
                reduce_motion,
                ..Default::default()
            };
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(375.0, 640.0),
                    )),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| pull.paint(ui, ui.available_rect_before_wrap()),
            );
            output.textures_delta.clear();
            let shapes: Vec<_> = output
                .shapes
                .into_iter()
                .filter_map(|clipped| match clipped.shape {
                    egui::Shape::Circle(circle) => Some(circle),
                    egui::Shape::Noop => None,
                    shape => panic!("unexpected refresh shape: {shape:?}"),
                })
                .collect();
            assert_eq!(shapes.len(), 3);
            assert!(shapes.iter().all(|shape| shape.center == shapes[0].center));
            [shapes[0].radius, shapes[1].radius, shapes[2].radius]
        }

        let [outer, dot, _] = circles_at(0.0, false);
        let [_, full, outline] = circles_at(1.06, false);
        assert!(dot < full && full < outer);
        assert_eq!(outline - full, 0.75);
        assert_eq!(circles_at(0.0, true), circles_at(0.7, true));
    }

    #[test]
    fn pull_refresh_stays_active_while_work_is_pending() {
        let ctx = egui::Context::default();
        let mut pull = PullRefresh {
            settle: Some(PullSettle {
                start: 1.0,
                y: 40.0,
                velocity: 0.0,
                progress: 1.0,
                phase: PullPhase::Returning,
            }),
            ..Default::default()
        };
        pull.refresh_started(&ctx);
        pull.update_work(8.0, true);
        assert!(matches!(pull.settle.unwrap().phase, PullPhase::Refreshing));
        pull.update_work(8.1, false);
        pull.update_work(9.0, false);
        assert!(pull.settle.is_none());
    }

    #[test]
    fn reset_forgets_an_in_progress_pull() {
        let mut pull = PullRefresh {
            origin: Some(egui::Pos2::ZERO),
            distance: PullRefresh::THRESHOLD,
            ..Default::default()
        };
        pull.reset();
        assert!(pull.origin.is_none());
        assert_eq!(pull.progress(), 0.0);
        assert!(pull.settle.is_none());
    }

    #[test]
    fn nav_slots_divide_the_frame_exactly_and_stay_tappable() {
        for width in [280.0, 320.0, 360.0, 374.0, 430.0] {
            let slot = nav_slot_width(width);
            assert!((slot * 5.0 - width).abs() < 0.01, "{width}");
            assert!(slot >= theme::TOUCH, "{width} -> {slot}");
        }
    }

    #[test]
    fn mosaic_blocks_average_the_source_image() {
        let image = egui::ColorImage::from_rgba_unmultiplied([32, 16], &vec![255u8; 32 * 16 * 4]);
        let mosaic = mosaic_image(&image, 8);
        assert_eq!(mosaic.size, [4, 2]);
        assert!(mosaic.pixels.iter().all(|pixel| *pixel == Color32::WHITE));
    }

    #[test]
    fn barcode_display_size_keeps_the_full_width_and_crops_the_height() {
        for available in [280.0, 320.0, 374.0, 430.0] {
            let size = barcode_display_size(available, [152, 48]);
            assert!((size.x - available).abs() < 0.01, "{available}");
            // The height is half of the full-width height.
            let half_height = available * 48.0 / 152.0 / 2.0;
            assert!((size.y - half_height).abs() < 0.01, "{available}");
            // The visible crop has the full source width and half the height.
            let crop_aspect = 152.0 / (48.0 / 2.0);
            assert!((size.x / size.y - crop_aspect).abs() < 0.01, "{available}");
        }
        let uv = barcode_uv();
        assert_eq!(uv.min.x, 0.0);
        assert_eq!(uv.max.x, 1.0);
        assert_eq!(uv.min.y, 0.25);
        assert_eq!(uv.max.y, 0.75);
        assert_eq!(barcode_display_size(200.0, [1000, 1]).y, 24.0);
    }

    #[test]
    fn barcode_cache_validates_png_and_toggles_reveal() {
        use base64::Engine as _;
        // 1x1 transparent PNG.
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
            .unwrap();
        let mut cache = BarcodeCache::default();
        assert!(cache.set_png(Some(png.clone())));
        assert!(cache.has_image());
        assert_eq!(cache.image_size(), Some([1, 1]));
        assert!(!cache.revealed);
        cache.toggle_reveal();
        assert!(cache.revealed);
        cache.toggle_reveal();
        assert!(!cache.revealed);
        assert!(!cache.set_png(Some(b"not a png".to_vec())));
        assert!(!cache.has_image());
    }

    #[test]
    fn barcode_reveal_does_not_paint_the_hint_over_the_image() {
        use base64::Engine as _;

        fn has_tap_hint(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text().contains("Tap to"),
                egui::Shape::Vec(shapes) => shapes.iter().any(has_tap_hint),
                _ => false,
            }
        }

        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        // 1x1 transparent PNG.
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
            .unwrap();
        let mut cache = BarcodeCache::default();
        assert!(cache.set_png(Some(png)));

        let mut hint_count = |revealed: bool| {
            cache.revealed = revealed;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(360.0, 260.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(360.0);
                barcode_card(ui, &mut cache, true, "Student ID");
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter(|shape| has_tap_hint(&shape.shape))
                .count()
        };

        assert_eq!(hint_count(true), 0, "revealed barcode must stay uncovered");
        assert_eq!(hint_count(false), 1, "hidden barcode keeps its tap hint");
    }

    #[test]
    fn text_on_tint_stays_dark() {
        assert_eq!(theme::text_on(theme::primary_tint()), theme::text());
    }

    #[test]
    fn header_menu_exposes_a_48pt_kebab_button() {
        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(360.0, 180.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.1),
            ..Default::default()
        };
        let mut action = None;
        let mut rect = None;
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(screen.width());
            let (next, response) = header_menu(ui, "Timetable", "", false);
            action = Some(next);
            rect = response.map(|response| response.rect);
        });
        output.textures_delta.clear();
        assert_eq!(action, Some(HeaderAction::None));
        let rect = rect.expect("menu button must expose its hit rect");
        assert!(screen.contains_rect(rect));
        assert_eq!(rect.width(), theme::TOUCH);
        assert_eq!(rect.height(), theme::TOUCH);
    }

    #[test]
    fn header_bell_click_uses_the_48pt_right_target() {
        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(360.0, 180.0));
        let mut clock = 0.0;
        let mut clicked = false;
        let mut frame = |events: Vec<egui::Event>| {
            clock += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(clock),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(screen.width());
                let (_, bell) = header_bell(ui, "Home", "", false, 1);
                clicked |= bell;
            });
            output.textures_delta.clear();
        };

        // The 48pt target sits at the top-right of the header row.
        let center = egui::pos2(screen.right() - theme::TOUCH / 2.0, theme::TOUCH / 2.0);
        frame(vec![egui::Event::PointerMoved(egui::pos2(1.0, 1.0))]);
        frame(vec![
            egui::Event::PointerMoved(center),
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        frame(vec![egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);
        assert!(
            clicked,
            "a click at the bell centre must open notifications"
        );
    }

    #[test]
    fn header_refresh_click_uses_the_painted_rect() {
        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(360.0, 180.0));
        let mut clock = 0.0;
        let mut clicked = false;
        let mut frame = |events: Vec<egui::Event>| -> Option<Rect> {
            clock += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(clock),
                events,
                ..Default::default()
            };
            let mut refresh_rect = None;
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(screen.width());
                let (action, rect) = header_inner(
                    ui,
                    "Modules",
                    "Enrolled modules and attendance rates",
                    false,
                    true,
                );
                clicked |= action == HeaderAction::Refresh;
                refresh_rect = rect;
            });
            output.textures_delta.clear();
            refresh_rect
        };

        let rect = frame(vec![egui::Event::PointerMoved(egui::pos2(1.0, 1.0))])
            .expect("refresh control must expose its hit rect");
        let center = rect.center();
        assert!(screen.contains_rect(rect), "hit rect must stay on screen");
        assert_eq!(rect.width(), theme::TOUCH);
        assert_eq!(rect.height(), theme::TOUCH);

        frame(vec![
            egui::Event::PointerMoved(center),
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        frame(vec![egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);
        assert!(clicked, "a click at the painted icon centre must refresh");
    }

    #[test]
    fn focused_field_keeps_the_ime_while_scrolled_out_of_view() {
        let ctx = egui::Context::default();
        apprewrite_theme::apply(&ctx, apprewrite_theme::ThemePreference::Light, None);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(360.0, 400.0));
        let field = egui::Id::unique("ime_field");
        let mut text = String::from("CS101");
        let mut clock = 0.0;
        let mut frame = |offset: f32, keep: bool| -> bool {
            clock += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(clock),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .vertical_scroll_offset(offset)
                    .show(ui, |ui| {
                        ui.add(egui::TextEdit::singleline(&mut text).id(field));
                        ui.add_space(1_000.0);
                    });
                if keep {
                    keep_ime_while_clipped(ui.ctx());
                }
            });
            output.textures_delta.clear();
            output.platform_output.ime.is_some()
        };

        ctx.memory_mut(|memory| memory.request_focus(field));
        frame(0.0, true);
        assert!(frame(0.0, true), "a visible focused field reports the IME");
        // Without the guard egui drops the IME output as soon as the field is
        // clipped, which egui-winit turns into a keyboard hide.
        assert!(!frame(600.0, false), "egui alone drops the clipped IME");
        assert!(frame(600.0, true), "the guard keeps the keyboard requested");
        assert!(
            frame(0.0, true),
            "the field reports again once back in view"
        );

        ctx.memory_mut(|memory| memory.surrender_focus(field));
        frame(600.0, true);
        assert!(!frame(600.0, true), "no IME once the field lost focus");
    }
}
