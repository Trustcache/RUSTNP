//! Loading placeholders: the braille scan, the shimmer skeleton with spinning
//! attendance rings, the exam terminal log and the count-up easing.
//!
//! Every placeholder is painted (braille dots are circles, not glyphs) so no
//! extra font is needed, and every animated one asks for the next frame.

use std::f32::consts::{FRAC_PI_2, TAU};

use egui::{Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

use apprewrite_theme as theme;

fn now(ui: &Ui) -> f64 {
    ui.input(|input| input.time)
}

/// Strong ease-out, the curve every arrival here uses.
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

// ---------------------------------------------------------------------------
// Braille scan
// ---------------------------------------------------------------------------

/// Dot spacing inside a braille cell.
const DOT_PITCH: f32 = 3.4;
/// Horizontal pitch from one cell to the next.
const CELL_PITCH: f32 = 9.0;
/// Height of one braille line (four dots plus breathing room).
const LINE_PITCH: f32 = 4.0 * DOT_PITCH + 7.0;
/// Cell fill order, matching ⠁ ⠃ ⠇ ⡇ ⡏ ⡟ ⡿ ⣿: the left column top to
/// bottom, then the right column.
const FILL_ORDER: [(f32, f32); 8] = [
    (0.0, 0.0),
    (0.0, 1.0),
    (0.0, 2.0),
    (0.0, 3.0),
    (1.0, 0.0),
    (1.0, 1.0),
    (1.0, 2.0),
    (1.0, 3.0),
];

const SCAN_SPEED: f64 = 20.0;
const SCAN_TRAIL_CELLS: f64 = 24.0;
// Shorter gaps down the stack keep the sweep from feeling like a queue.
const SCAN_ROW_DELAYS: [f64; 6] = [0.0, 0.18, 0.33, 0.46, 0.58, 0.69];

#[derive(Clone, Copy)]
struct SweepRun {
    started_at: f64,
    last_frame: u64,
    motion_enabled: bool,
}

/// One clock for a stack of loading widgets, independent of scroll position.
pub struct BrailleSweep {
    elapsed: Option<f64>,
    width: f32,
}

impl BrailleSweep {
    pub fn track(ui: &Ui, key: &str) -> Self {
        let id = egui::Id::unique(("braille-sweep", ui.ctx().viewport_id(), key));
        let frame = ui.ctx().cumulative_frame_nr();
        let time = now(ui);
        let active = ui.ctx().data(|data| data.get_temp::<SweepRun>(id));
        let mut run = match active.filter(|run| frame.saturating_sub(run.last_frame) <= 1) {
            Some(run) => run,
            None => SweepRun {
                started_at: time,
                last_frame: frame,
                motion_enabled: apprewrite_platform::system_animations_enabled(),
            },
        };
        run.last_frame = frame;
        ui.ctx().data_mut(|data| data.insert_temp(id, run));
        Self {
            elapsed: (run.motion_enabled && ui.style().animation_time > 0.0)
                .then_some((time - run.started_at).max(0.0)),
            width: ui.ctx().content_rect().width(),
        }
    }

    fn cycle_secs(width: f32) -> f64 {
        (f64::from(width / CELL_PITCH) + SCAN_TRAIL_CELLS) / SCAN_SPEED
            + SCAN_ROW_DELAYS[SCAN_ROW_DELAYS.len() - 1]
    }

    fn band_at(elapsed: f64, width: f32, row: usize) -> Option<f32> {
        let delay = SCAN_ROW_DELAYS[row.min(SCAN_ROW_DELAYS.len() - 1)];
        let phase = elapsed % Self::cycle_secs(width) - delay;
        (phase >= 0.0).then_some((phase * SCAN_SPEED) as f32)
    }

    fn band(&self, row: usize) -> Option<f32> {
        Self::band_at(self.elapsed?, self.width, row)
    }
}

/// Shortest time a held placeholder stays up to avoid a single-frame flash.
pub const MIN_PLACEHOLDER_SECS: f64 = 1.3;
/// Fade-in for the real content after a placeholder hands over.
const REVEAL_SECS: f64 = 0.24;

#[derive(Clone, Copy, Default)]
struct HoldState {
    shown_at: Option<f64>,
    released_at: Option<f64>,
}

/// What a screen should draw while a placeholder is held.
pub enum Hold {
    Placeholder,
    /// Content drawn at this opacity (fades 0→1 after a hold).
    Content(f32),
}

/// Keep a placeholder visible for at least [`MIN_PLACEHOLDER_SECS`] after it
/// first appears, then fade the content in.
pub fn hold(ui: &Ui, key: &str, loading: bool) -> Hold {
    let id = egui::Id::unique(("placeholder-hold", key));
    let t = now(ui);
    let mut state = ui
        .ctx()
        .data(|data| data.get_temp::<HoldState>(id))
        .unwrap_or_default();
    let result = match (loading, state.shown_at) {
        (true, None) => {
            state = HoldState {
                shown_at: Some(t),
                released_at: None,
            };
            Hold::Placeholder
        }
        (true, Some(_)) => {
            if state.released_at.is_some() {
                state = HoldState {
                    shown_at: Some(t),
                    released_at: None,
                };
            }
            Hold::Placeholder
        }
        (false, Some(shown)) if state.released_at.is_none() => {
            if t - shown < MIN_PLACEHOLDER_SECS {
                ui.ctx().request_repaint();
                Hold::Placeholder
            } else {
                state.released_at = Some(t);
                ui.ctx().request_repaint();
                Hold::Content(0.0)
            }
        }
        (false, Some(_)) => {
            let released = state.released_at.unwrap_or(t);
            let p = ((t - released) / REVEAL_SECS) as f32;
            if p >= 1.0 {
                state = HoldState::default();
                Hold::Content(1.0)
            } else {
                ui.ctx().request_repaint();
                Hold::Content(ease_out(p))
            }
        }
        (false, None) => Hold::Content(1.0),
    };
    ui.ctx().data_mut(|data| data.insert_temp(id, state));
    result
}

fn paint_braille_cell(painter: &Painter, origin: Pos2, level: usize, scale: f32, colour: Color32) {
    let radius = 1.15 * scale;
    for &(col, row) in FILL_ORDER.iter().take(level) {
        painter.circle_filled(origin + vec2(col, row) * DOT_PITCH * scale, radius, colour);
    }
}

/// Paint braille lines whose widths are fractions of the available width.
/// `scale` enlarges every dot for headline-sized placeholders.
pub fn braille_lines(ui: &mut Ui, widths: &[f32], scale: f32, sweep: &BrailleSweep, row: usize) {
    let width = ui.available_width().max(1.0);
    let line_height = LINE_PITCH * scale;
    let height = line_height * widths.len() as f32 - (line_height - 4.0 * DOT_PITCH * scale);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height.max(1.0)), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let band = sweep.band(row);
    let painter = ui.painter();
    let base = theme::muted().gamma_multiply(0.38);
    let hot = theme::primary();
    let pitch = CELL_PITCH * scale;
    for (line, fraction) in widths.iter().enumerate() {
        if *fraction <= 0.0 {
            continue;
        }
        let cells = ((width * fraction.clamp(0.0, 1.0)) / pitch)
            .floor()
            .max(1.0) as usize;
        let top = rect.top() + line as f32 * line_height;
        for cell in 0..cells {
            let x = cell as f32 * pitch;
            let diagonal = x / CELL_PITCH + line as f32 * scale * 3.0;
            let level = band.map_or(1.0, |band| (8.0 - (diagonal - band).abs() * 0.9).max(1.0));
            let heat = (level - 1.0) / 7.0;
            let colour = base.lerp_to_gamma(hot, heat);
            paint_braille_cell(
                painter,
                pos2(rect.left() + x, top),
                level.round() as usize,
                scale,
                colour,
            );
        }
    }
    if sweep.elapsed.is_some() {
        ui.ctx().request_repaint();
    }
}

/// A card-shaped braille placeholder.
pub fn braille_card(ui: &mut Ui, widths: &[f32], sweep: &BrailleSweep, row: usize) {
    crate::widgets::card(ui, |ui| braille_lines(ui, widths, 1.0, sweep, row));
}

/// Braille stand-in for one GPA metric tile.
pub fn braille_metric(ui: &mut Ui, accent: Color32, sweep: &BrailleSweep, row: usize) {
    egui::Frame::new()
        .fill(accent.gamma_multiply(0.10))
        .corner_radius(CornerRadius::same(theme::RADIUS_CONTROL))
        .inner_margin(egui::Margin::symmetric(12, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            braille_lines(ui, &[0.85, 0.5], 1.0, sweep, row);
            ui.add_space(6.0);
            braille_lines(ui, &[0.6], 1.4, sweep, row);
        });
}

/// The braille ring a terminal line shows while its step is running: three
/// dots chase each other around the cell's outline.
fn braille_spinner(painter: &Painter, origin: Pos2, time: f64, colour: Color32) {
    const RING: [(f32, f32); 8] = [
        (0.0, 0.0),
        (1.0, 0.0),
        (1.0, 1.0),
        (1.0, 2.0),
        (1.0, 3.0),
        (0.0, 3.0),
        (0.0, 2.0),
        (0.0, 1.0),
    ];
    let head = (time * 12.0) as usize;
    for trail in 0..3 {
        let (col, row) = RING[(head + 8 - trail) % 8];
        painter.circle_filled(
            origin + vec2(col, row) * DOT_PITCH,
            1.2,
            colour.gamma_multiply(1.0 - trail as f32 * 0.3),
        );
    }
}

// ---------------------------------------------------------------------------
// Shimmer skeleton and spinning rings
// ---------------------------------------------------------------------------

fn bone_colour() -> Color32 {
    theme::primary_tint()
}

/// One skeleton bone with a shared shimmer sweep. The highlight position is
/// derived from screen coordinates, so all bones shine as one diagonal wave.
pub fn bone(ui: &Ui, rect: Rect) {
    let radius = CornerRadius::same((rect.height() / 2.0).min(8.0) as u8);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, bone_colour());

    let screen = ui.ctx().content_rect().width().max(1.0);
    let period = 1.4;
    let phase = (now(ui) as f32 % period) / period;
    let band = 140.0;
    let centre = -band + phase * (screen + band * 2.0) + rect.top() * 0.18 - 60.0;
    let left = centre - band / 2.0;
    let right = centre + band / 2.0;
    if right < rect.left() || left > rect.right() {
        return;
    }
    let shine = if theme::is_dark() {
        Color32::from_white_alpha(18)
    } else {
        Color32::from_white_alpha(150)
    };
    let mut mesh = Mesh::default();
    let xs = [left, centre, right];
    let colours = [Color32::TRANSPARENT, shine, Color32::TRANSPARENT];
    for (x, colour) in xs.iter().zip(colours) {
        mesh.colored_vertex(pos2(*x, rect.top()), colour);
        mesh.colored_vertex(pos2(*x, rect.bottom()), colour);
    }
    for segment in 0..2u32 {
        let i = segment * 2;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 3, i + 2);
    }
    painter
        .with_clip_rect(rect.shrink2(vec2(radius.nw as f32 * 0.3, 0.0)))
        .add(egui::Shape::mesh(mesh));
}

/// An attendance ring whose arc spins with an ease-in-out turn. `phase`
/// offsets rows so a list of rings does not move in lockstep.
pub fn spinning_ring(ui: &Ui, centre: Pos2, radius: f32, stroke: f32, phase: f32) {
    let painter = ui.painter();
    painter.circle_stroke(
        centre,
        radius,
        Stroke::new(stroke, theme::primary_tint_deep()),
    );
    let period = 1.1;
    let t = ((now(ui) as f32 + phase) % period) / period;
    let start = -FRAC_PI_2 + TAU * ease_in_out(t);
    let sweep = TAU * 0.28;
    let segments = 24;
    let points: Vec<Pos2> = (0..=segments)
        .map(|index| {
            let angle = start + sweep * index as f32 / segments as f32;
            centre + vec2(angle.cos(), angle.sin()) * radius
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        Stroke::new(stroke, theme::primary()),
    ));
    ui.ctx().request_repaint();
}

/// Skeleton for one Modules row: spinning ring, name and code bones.
pub fn module_row_skeleton(ui: &mut Ui, index: usize) {
    crate::widgets::card(ui, |ui| {
        let width = ui.available_width().max(1.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::hover());
        spinning_ring(
            ui,
            rect.left_center() + vec2(24.0, 0.0),
            21.0,
            4.0,
            index as f32 * 0.12,
        );
        let text_left = rect.left() + 48.0 + 12.0;
        let text_width = (rect.right() - text_left - 24.0).max(1.0);
        let name = [0.78, 0.62, 0.7, 0.55, 0.66][index % 5];
        bone(
            ui,
            Rect::from_min_size(
                pos2(text_left, rect.center().y - 15.0),
                vec2(text_width * name, 13.0),
            ),
        );
        bone(
            ui,
            Rect::from_min_size(
                pos2(text_left, rect.center().y + 5.0),
                vec2(text_width * 0.32, 10.0),
            ),
        );
    });
    ui.add_space(10.0);
}

/// Skeleton for the module attendance summary card and its record rows.
pub fn module_detail_skeleton(ui: &mut Ui) {
    crate::widgets::card(ui, |ui| {
        let width = ui.available_width().max(1.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 76.0), Sense::hover());
        spinning_ring(ui, rect.left_center() + vec2(38.0, 0.0), 32.0, 7.0, 0.0);
        let left = rect.left() + 76.0 + 12.0;
        let text_width = (rect.right() - left).max(1.0);
        bone(
            ui,
            Rect::from_min_size(pos2(left, rect.top() + 14.0), vec2(text_width * 0.55, 16.0)),
        );
        bone(
            ui,
            Rect::from_min_size(pos2(left, rect.top() + 42.0), vec2(text_width * 0.8, 10.0)),
        );
        ui.add_space(12.0);
        let gap = 8.0;
        let tile = ((ui.available_width() - gap * 2.0) / 3.0).max(1.0);
        let (row, _) = ui.allocate_exact_size(Vec2::new(width, 54.0), Sense::hover());
        for index in 0..3 {
            bone(
                ui,
                Rect::from_min_size(
                    pos2(row.left() + index as f32 * (tile + gap), row.top()),
                    vec2(tile, 54.0),
                ),
            );
        }
    });
    ui.add_space(14.0);
    for index in 0..4 {
        crate::widgets::card(ui, |ui| {
            let width = ui.available_width().max(1.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::hover());
            bone(
                ui,
                Rect::from_center_size(rect.left_center() + vec2(17.0, 0.0), Vec2::splat(34.0)),
            );
            bone(
                ui,
                Rect::from_min_size(
                    pos2(rect.left() + 46.0, rect.top() + 3.0),
                    vec2(width * [0.34, 0.3, 0.36, 0.32][index], 12.0),
                ),
            );
            bone(
                ui,
                Rect::from_min_size(
                    pos2(rect.left() + 46.0, rect.top() + 21.0),
                    vec2(width * 0.22, 10.0),
                ),
            );
            bone(
                ui,
                Rect::from_min_size(
                    pos2(rect.right() - 72.0, rect.center().y - 13.0),
                    vec2(72.0, 26.0),
                ),
            );
        });
        ui.add_space(6.0);
    }
}

// ---------------------------------------------------------------------------
// Exam terminal log
// ---------------------------------------------------------------------------

/// Progress of the exam terminal, kept in egui memory between frames.
#[derive(Clone, Debug, Default)]
pub struct Terminal {
    started: f64,
    finished: Option<f64>,
    failed: bool,
    modules: usize,
    gpa: String,
}

const TYPE_SECS_PER_CHAR: f64 = 0.014;
const STEP_GAP: f64 = 0.12;
const HOLD_SECS: f64 = 0.9;
const COLLAPSE_SECS: f64 = 0.28;

const COMMAND: &str = "npgo results --sem current";

impl Terminal {
    fn id() -> egui::Id {
        egui::Id::unique("exam-terminal-log")
    }

    /// Start a run when a load begins; record its outcome when it ends.
    /// Returns the terminal to draw, or `None` once it has collapsed.
    pub fn track(
        ui: &Ui,
        loading: bool,
        outcome: impl FnOnce() -> (bool, usize, String),
    ) -> Option<Self> {
        let time = now(ui);
        let mut term: Option<Self> = ui.ctx().data(|data| data.get_temp(Self::id()));
        match (&mut term, loading) {
            (None, true) => {
                term = Some(Self {
                    started: time,
                    ..Self::default()
                });
            }
            (Some(run), false) if run.finished.is_none() => {
                let (failed, modules, gpa) = outcome();
                run.finished = Some(time);
                run.failed = failed;
                run.modules = modules;
                run.gpa = gpa;
            }
            _ => {}
        }
        if term.as_ref().is_some_and(|run| run.gone(time)) {
            term = None;
        }
        ui.ctx().data_mut(|data| match &term {
            Some(run) => {
                data.insert_temp(Self::id(), run.clone());
            }
            None => {
                data.remove::<Self>(Self::id());
            }
        });
        term
    }

    fn command_done(&self) -> f64 {
        self.started + COMMAND.len() as f64 * TYPE_SECS_PER_CHAR + 0.08
    }

    /// When the fetch line resolves: the real reply time, but never before
    /// the line has been on screen long enough to read.
    fn fetch_done(&self) -> Option<f64> {
        let fetch_shown = self.command_done() + STEP_GAP * 2.0;
        self.finished.map(|done| done.max(fetch_shown + 0.15))
    }

    fn collapse_start(&self) -> Option<f64> {
        self.fetch_done().map(|done| {
            done + STEP_GAP * 2.0
                + if self.failed {
                    HOLD_SECS * 2.0
                } else {
                    HOLD_SECS
                }
        })
    }

    fn gone(&self, time: f64) -> bool {
        self.collapse_start()
            .is_some_and(|start| time > start + COLLAPSE_SECS)
    }

    /// Paint the log. Height and opacity collapse together at the end so the
    /// results underneath slide up as the panel leaves.
    pub fn show(&self, ui: &mut Ui) {
        let time = now(ui);
        ui.ctx().request_repaint();
        let collapse = self.collapse_start().map_or(0.0, |start| {
            ease_out(((time - start) / COLLAPSE_SECS) as f32)
        });
        let mono = egui::FontId::monospace(12.0);
        let line_h = 19.0;
        let padding = 14.0;
        let steps = self.lines(time);
        let full_height = padding * 2.0 + 6.0 + line_h * 5.0;
        let height = full_height * (1.0 - collapse);
        let width = ui.available_width().max(1.0);
        // The gap below the panel collapses with it, so nothing jumps when
        // the panel is finally removed.
        let (slot, _) = ui.allocate_exact_size(
            Vec2::new(width, height + 10.0 * (1.0 - collapse)),
            Sense::hover(),
        );
        let rect = Rect::from_min_size(slot.min, Vec2::new(width, height));
        if height <= 0.5 {
            return;
        }
        let alpha = 1.0 - collapse;
        let painter = ui.painter().with_clip_rect(rect);
        let panel = Color32::from_rgb(18, 13, 24);
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_CARD),
            panel.gamma_multiply(alpha),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_CARD),
            Stroke::new(1.0, theme::primary().gamma_multiply(0.35 * alpha)),
            egui::StrokeKind::Inside,
        );

        let text = Color32::from_rgb(222, 214, 232).gamma_multiply(alpha);
        let dim = Color32::from_rgb(140, 128, 156).gamma_multiply(alpha);
        let accent = Color32::from_rgb(208, 142, 240).gamma_multiply(alpha);
        let ok = Color32::from_rgb(98, 214, 138).gamma_multiply(alpha);
        let fail = Color32::from_rgb(255, 120, 110).gamma_multiply(alpha);

        let left = rect.left() + padding;
        let right = rect.right() - padding;
        let mut y = rect.top() + padding;
        for line in steps {
            match line {
                Line::Command(shown) => {
                    painter.text(
                        pos2(left, y),
                        egui::Align2::LEFT_TOP,
                        "$",
                        mono.clone(),
                        accent,
                    );
                    let typed: String = COMMAND.chars().take(shown).collect();
                    let galley = painter.layout_no_wrap(typed, mono.clone(), text);
                    let x = left + 14.0;
                    let end = x + galley.size().x;
                    painter.galley(pos2(x, y), galley, text);
                    if shown < COMMAND.len() || (time * 2.0) as i64 % 2 == 0 {
                        painter.rect_filled(
                            Rect::from_min_size(pos2(end + 1.0, y + 1.0), vec2(7.0, 14.0)),
                            CornerRadius::ZERO,
                            accent,
                        );
                    }
                }
                Line::Step {
                    tag,
                    label,
                    state,
                    elapsed,
                } => {
                    painter.text(
                        pos2(left, y),
                        egui::Align2::LEFT_TOP,
                        tag,
                        mono.clone(),
                        dim,
                    );
                    painter.text(
                        pos2(left + 56.0, y),
                        egui::Align2::LEFT_TOP,
                        label,
                        mono.clone(),
                        text,
                    );
                    if let Some(elapsed) = elapsed {
                        painter.text(
                            pos2(right - 34.0, y),
                            egui::Align2::RIGHT_TOP,
                            format!("{elapsed:.1}s"),
                            mono.clone(),
                            dim,
                        );
                    }
                    match state {
                        StepState::Running => {
                            braille_spinner(&painter, pos2(right - 8.0, y + 2.0), time, accent)
                        }
                        StepState::Ok => {
                            painter.text(
                                pos2(right, y),
                                egui::Align2::RIGHT_TOP,
                                "ok",
                                mono.clone(),
                                ok,
                            );
                        }
                        StepState::Failed => {
                            painter.text(
                                pos2(right, y),
                                egui::Align2::RIGHT_TOP,
                                "fail",
                                mono.clone(),
                                fail,
                            );
                        }
                    }
                }
                Line::Summary(summary, good) => {
                    let colour = if good { ok } else { fail };
                    let mark = pos2(left + 4.0, y + 8.0);
                    if good {
                        painter.add(egui::Shape::line(
                            vec![
                                mark + vec2(-4.0, 0.0),
                                mark + vec2(-1.0, 3.5),
                                mark + vec2(5.0, -4.0),
                            ],
                            Stroke::new(1.8, colour),
                        ));
                    } else {
                        let s = Stroke::new(1.8, colour);
                        painter.line_segment([mark + vec2(-3.5, -3.5), mark + vec2(3.5, 3.5)], s);
                        painter.line_segment([mark + vec2(3.5, -3.5), mark + vec2(-3.5, 3.5)], s);
                    }
                    painter.text(
                        pos2(left + 14.0, y),
                        egui::Align2::LEFT_TOP,
                        summary,
                        mono.clone(),
                        colour,
                    );
                }
            }
            y += line_h;
        }

        // Honest progress hairline: each finished step owns a share, and the
        // running fetch creeps towards its cap without ever claiming done.
        let progress = self.progress(time);
        let bar = Rect::from_min_max(
            pos2(left, rect.bottom() - padding + 2.0),
            pos2(right, rect.bottom() - padding + 4.0),
        );
        painter.rect_filled(bar, CornerRadius::same(1), dim.gamma_multiply(0.35));
        painter.rect_filled(
            Rect::from_min_max(
                bar.min,
                pos2(bar.left() + bar.width() * progress, bar.bottom()),
            ),
            CornerRadius::same(1),
            if self.failed { fail } else { accent },
        );
    }

    fn progress(&self, time: f64) -> f32 {
        let typed =
            ((time - self.started) / (self.command_done() - self.started)).clamp(0.0, 1.0) as f32;
        let fetch_start = self.command_done() + STEP_GAP * 2.0;
        match self.fetch_done() {
            Some(done) if time >= done => {
                let tail = ((time - done) / (STEP_GAP * 2.0)).clamp(0.0, 1.0) as f32;
                0.85 + 0.15 * ease_out(tail)
            }
            _ if time >= fetch_start => {
                let dt = (time - fetch_start) as f32;
                0.3 + 0.55 * 0.9 * (1.0 - (-dt / 1.2).exp())
            }
            _ => 0.3 * typed,
        }
    }

    fn lines(&self, time: f64) -> Vec<Line> {
        let mut lines = Vec::new();
        let typed = ((time - self.started) / TYPE_SECS_PER_CHAR).max(0.0) as usize;
        lines.push(Line::Command(typed.min(COMMAND.len())));
        let auth_at = self.command_done();
        if time < auth_at {
            return lines;
        }
        lines.push(Line::Step {
            tag: "auth",
            label: "session".to_owned(),
            state: if time > auth_at + STEP_GAP {
                StepState::Ok
            } else {
                StepState::Running
            },
            elapsed: None,
        });
        let fetch_at = auth_at + STEP_GAP * 2.0;
        if time < fetch_at {
            return lines;
        }
        let fetch_done = self.fetch_done();
        let resolved = fetch_done.is_some_and(|done| time >= done);
        let elapsed_end = if resolved {
            fetch_done.unwrap_or(time)
        } else {
            time
        };
        lines.push(Line::Step {
            tag: "fetch",
            label: "exam results".to_owned(),
            state: match (resolved, self.failed) {
                (false, _) => StepState::Running,
                (true, false) => StepState::Ok,
                (true, true) => StepState::Failed,
            },
            elapsed: Some((elapsed_end - fetch_at).max(0.0) as f32),
        });
        let Some(done) = fetch_done.filter(|done| time >= *done) else {
            return lines;
        };
        if self.failed {
            if time >= done + STEP_GAP {
                lines.push(Line::Summary("results unavailable".to_owned(), false));
            }
            return lines;
        }
        if time >= done + STEP_GAP {
            let noun = if self.modules == 1 {
                "module"
            } else {
                "modules"
            };
            lines.push(Line::Step {
                tag: "parse",
                label: format!("{} {noun}", self.modules),
                state: StepState::Ok,
                elapsed: None,
            });
        }
        if time >= done + STEP_GAP * 2.0 {
            let summary = if self.gpa.trim().is_empty() {
                "ready".to_owned()
            } else {
                format!("GPA {} · ready", self.gpa.trim())
            };
            lines.push(Line::Summary(summary, true));
        }
        lines
    }
}

enum StepState {
    Running,
    Ok,
    Failed,
}

enum Line {
    Command(usize),
    Step {
        tag: &'static str,
        label: String,
        state: StepState,
        elapsed: Option<f32>,
    },
    Summary(String, bool),
}

// ---------------------------------------------------------------------------
// Count-up
// ---------------------------------------------------------------------------

const FILL_SECS: f64 = 0.55;

fn fill_id() -> egui::Id {
    egui::Id::unique("module-attendance-fill")
}

/// Eased 0→1 progress for the module attendance ring fill and count-up. It
/// restarts whenever a different module is shown, and immediately (no delay)
/// on the first frame its data is on screen.
pub fn module_fill(ui: &Ui, module_id: &str) -> f32 {
    let time = now(ui);
    let id = fill_id();
    let start = ui
        .ctx()
        .data_mut(|data| match data.get_temp::<(String, f64)>(id) {
            Some((module, start)) if module == module_id => start,
            _ => {
                data.insert_temp(id, (module_id.to_owned(), time));
                time
            }
        });
    let t = ((time - start) / FILL_SECS) as f32;
    if t < 1.0 {
        ui.ctx().request_repaint();
    }
    ease_out(t)
}

/// Forget the last fill so opening a module again replays it.
pub fn reset_module_fill(ui: &Ui) {
    ui.ctx()
        .data_mut(|data| data.remove::<(String, f64)>(fill_id()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(finished: Option<f64>, failed: bool) -> Terminal {
        Terminal {
            started: 0.0,
            finished,
            failed,
            modules: 6,
            gpa: "3.72".to_owned(),
        }
    }

    #[test]
    fn braille_cascade_starts_in_row_order_and_stays_staggered_on_repeat() {
        for cycle in [0.0, BrailleSweep::cycle_secs(400.0)] {
            let band = |elapsed, row| BrailleSweep::band_at(cycle + elapsed, 400.0, row);
            assert!(band(0.01, 0).is_some());
            assert!(band(0.01, 1).is_none());
            assert!(band(0.20, 1).is_some());
            assert!(band(0.20, 2).is_none());
            assert!(band(0.36, 2).is_some());
            assert!(band(0.36, 3).is_none());
            assert!(band(0.50, 3).is_some());
            assert!(band(0.50, 4).is_none());
            assert!(band(0.72, 5).is_some());
            assert!(band(0.72, 0) > band(0.72, 5));
        }
    }

    #[test]
    fn braille_cascade_restarts_after_the_placeholders_disappear() {
        let ctx = egui::Context::default();
        let input = |time| egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        ctx.run_ui(input(7.5), |ui| {
            assert!(BrailleSweep::track(ui, "home").band(1).is_none());
        })
        .textures_delta
        .clear();
        ctx.run_ui(input(7.75), |ui| {
            assert!(BrailleSweep::track(ui, "home").band(1).is_some());
            assert!(BrailleSweep::track(ui, "exams").band(1).is_none());
        })
        .textures_delta
        .clear();
        ctx.run_ui(input(7.76), |_| {}).textures_delta.clear();
        ctx.run_ui(input(8.0), |ui| {
            assert!(BrailleSweep::track(ui, "home").band(1).is_none());
        })
        .textures_delta
        .clear();
    }

    #[test]
    fn braille_cascade_is_static_when_animations_are_disabled() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        ctx.run_ui(Default::default(), |ui| {
            let sweep = BrailleSweep::track(ui, "home");
            assert!(sweep.band(0).is_none());
            assert!(sweep.band(3).is_none());
        })
        .textures_delta
        .clear();
    }

    #[test]
    fn terminal_waits_for_the_reply_before_finishing() {
        let pending = run(None, false);
        assert!(!pending.gone(60.0), "never collapses while loading");
        assert!(pending.progress(60.0) < 0.85, "never claims done");
        assert!(matches!(
            pending.lines(60.0).last(),
            Some(Line::Step {
                state: StepState::Running,
                ..
            })
        ));
    }

    #[test]
    fn terminal_reports_then_collapses() {
        let done = run(Some(2.0), false);
        let fetch = done.fetch_done().unwrap();
        assert!(fetch >= 2.0);
        let lines = done.lines(fetch + STEP_GAP * 2.0);
        assert!(
            matches!(lines.last(), Some(Line::Summary(text, true)) if text == "GPA 3.72 · ready")
        );
        let collapse = done.collapse_start().unwrap();
        assert!(!done.gone(collapse));
        assert!(done.gone(collapse + COLLAPSE_SECS + 0.01));
    }

    #[test]
    fn a_fast_reply_still_shows_each_step() {
        let instant = run(Some(0.0), false);
        assert!(instant.fetch_done().unwrap() > instant.command_done());
    }

    #[test]
    fn a_failed_load_holds_longer() {
        let ok = run(Some(2.0), false).collapse_start().unwrap();
        let failed = run(Some(2.0), true).collapse_start().unwrap();
        assert!(failed > ok);
    }
}
