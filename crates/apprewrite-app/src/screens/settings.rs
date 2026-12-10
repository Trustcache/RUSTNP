//! Settings: persisted appearance, sign-in rendering, session refresh and
//! diagnostic visibility.

use egui::Ui;

use crate::widgets::{self, HeaderAction};
use apprewrite_api::Screen;
use apprewrite_api::model::{ThemeChoice, WebViewRendering};
use apprewrite_service::state::{
    AppState, SPLASH_SCALE_MAX, SPLASH_SCALE_MIN, SPLASH_ZOOM_MAX, SPLASH_ZOOM_MIN,
};
use apprewrite_theme as theme;

pub fn ui(ui: &mut Ui, state: &mut AppState) -> Option<Screen> {
    if widgets::header(ui, "Settings", "", true, false) == HeaderAction::Back {
        state.back();
        return None;
    }
    super::banner(ui, state);
    widgets::error_banner(ui, state.last_error());

    let current_theme = state.color_theme().to_owned();
    let mut chosen_theme = None;
    let mut barcode_home = state.show_barcode_home();
    let mut barcode_more = state.show_barcode_more();
    group(ui, "Appearance", |ui| {
        field_label(ui, "Theme");
        let labels: Vec<&str> = ThemeChoice::ALL
            .iter()
            .map(|choice| choice.label())
            .collect();
        if let Some(index) = widgets::segmented(ui, &labels, state.theme_choice().index()) {
            state.set_theme(ThemeChoice::from_index(index));
        }
        ui.add_space(14.0);
        field_label(ui, "Color");
        chosen_theme = theme_grid(ui, &current_theme);
        row_divider(ui);
        widgets::toggle(ui, "Barcode on Home", &mut barcode_home);
        widgets::toggle(ui, "Barcode on More", &mut barcode_more);
    });
    if let Some((id, name)) = chosen_theme {
        state.set_color_theme(id, name);
        // The palette applies at the start of the next frame, so force that frame even when otherwise idle.
        ui.ctx().request_repaint();
    }
    if barcode_home != state.show_barcode_home() {
        state.set_show_barcode_home(barcode_home);
    }
    if barcode_more != state.show_barcode_more() {
        state.set_show_barcode_more(barcode_more);
    }

    let mut splash_action = None;
    group(ui, "Attendance animation", |ui| {
        splash_editor(ui, state);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if theme::small_button(ui, "Replace…") {
                splash_action = Some(true);
            }
            if state.splash_gif().is_some() && theme::small_button(ui, "Use default") {
                splash_action = Some(false);
            }
        });
    });
    match splash_action {
        Some(true) => {
            if let Err(err) = apprewrite_platform::pick_splash_gif() {
                state.note_settings_action(format!("Cannot open the picker: {err}"));
            }
        }
        Some(false) => {
            state.clear_splash_gif();
            let _ = apprewrite_platform::reset_splash_gif();
        }
        None => {}
    }

    let mut rendering_choice = None;
    let mut direct_saml = state.direct_saml_refresh();
    let mut show_diagnostics = state.show_diagnostics();
    let mut enhanced_qr = state.qr_enhanced_detection();
    let mut speedup_cam = state.experimental_speedup_cam();
    let mut decode_speedup = state.experimental_camera_decode_speedup();
    group(ui, "Advanced", |ui| {
        field_label(ui, "Sign-in rendering");
        let labels: Vec<&str> = WebViewRendering::ALL
            .iter()
            .map(|mode| mode.label())
            .collect();
        rendering_choice = widgets::segmented(ui, &labels, state.webview_rendering().index());
        ui.add_space(4.0);
        widgets::caption(
            ui,
            "Try Software if the sign-in page stays black or freezes.",
        );
        row_divider(ui);
        widgets::toggle(ui, "Direct SAML refresh", &mut direct_saml);
        widgets::toggle(ui, "Enhanced QR detection", &mut enhanced_qr);
        widgets::caption(
            ui,
            "Finds small or distant class codes with an on-device neural detector. \
             Each frame costs more, so leave it off unless scanning struggles.",
        );
        widgets::toggle(ui, "Experimental speedup-cam", &mut speedup_cam);
        widgets::caption(
            ui,
            "Off by default. On: scans every frame, uses direct QRCodeReader with zero-copy buffer, sets a center AF/AE region, triggers AF on tap, and keeps analysis resolution at 1080p or higher.",
        );
        widgets::toggle(
            ui,
            "Experimental camera-decode speedup",
            &mut decode_speedup,
        );
        widgets::caption(
            ui,
            "Off by default. On: tries a faster full-frame GlobalHistogramBinarizer pass before HybridBinarizer fallback.",
        );
        widgets::toggle(ui, "Diagnostic messages", &mut show_diagnostics);
        if show_diagnostics {
            widgets::caption(ui, &format!("Saved in {}", state.storage_info().directory));
        }
    });
    if let Some(index) = rendering_choice {
        state.set_webview_rendering(WebViewRendering::from_index(index));
    }
    if direct_saml != state.direct_saml_refresh() {
        state.set_direct_saml_refresh(direct_saml);
    }
    if enhanced_qr != state.qr_enhanced_detection() {
        state.set_qr_enhanced_detection(enhanced_qr);
    }
    if speedup_cam != state.experimental_speedup_cam() {
        state.set_experimental_speedup_cam(speedup_cam);
    }
    if decode_speedup != state.experimental_camera_decode_speedup() {
        state.set_experimental_camera_decode_speedup(decode_speedup);
    }
    if show_diagnostics != state.show_diagnostics() {
        state.set_show_diagnostics(show_diagnostics);
    }

    let mut check_updates = false;
    group(ui, "About", |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("NP GO")
                        .font(theme::font_semi(14.0))
                        .color(theme::text_strong()),
                );
                let version = ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                            .font(theme::font_body(12.0))
                            .color(theme::muted()),
                    )
                    .selectable(false)
                    .sense(egui::Sense::click()),
                );
                let _ = &version;
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                check_updates = theme::small_button(ui, "Check for updates");
            });
        });
    });
    if check_updates {
        state.request_update_check();
        ui.ctx().request_repaint();
    }
    super::status(ui, state);
    None
}

/// Section label followed by one card holding that section's rows.
fn group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    theme::section(ui, title);
    widgets::card(ui, add);
}

/// Small label above a control inside a group card.
fn field_label(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .font(theme::font_semi(13.5))
            .color(theme::text_strong()),
    );
    ui.add_space(8.0);
}

/// Hairline between unrelated rows of the same group card.
fn row_divider(ui: &mut Ui) {
    ui.add_space(10.0);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::divider());
    ui.add_space(2.0);
}

/// Live preview of the Attendance splash plus its size and picture controls.
/// Every control is edited as a draft while a finger or the mouse is down, then
/// saved once on release so dragging does not rewrite settings every frame.
fn splash_editor(ui: &mut Ui, state: &mut AppState) {
    let scale_min = f32::from(SPLASH_SCALE_MIN);
    let scale_max = f32::from(SPLASH_SCALE_MAX);
    let zoom_min = f32::from(SPLASH_ZOOM_MIN);
    let zoom_max = f32::from(SPLASH_ZOOM_MAX);
    let scale_id = ui.scope_id().with("splash_scale_draft");
    let zoom_id = ui.scope_id().with("splash_zoom_draft");
    let pan_id = ui.scope_id().with("splash_pan_draft");
    let saved_scale = state.splash_scale_percent();
    let saved_zoom = state.splash_zoom_percent();
    let saved_pan = state.splash_pan_percent();
    let mut scale = ui
        .data(|data| data.get_temp::<f32>(scale_id))
        .unwrap_or(f32::from(saved_scale));
    let mut zoom = ui
        .data(|data| data.get_temp::<f32>(zoom_id))
        .unwrap_or(f32::from(saved_zoom));
    // Pan is a whole percent of the crop slack, matching the persisted value;
    // the painter takes the normalized -1..=1 form.
    let mut pan = ui
        .data(|data| data.get_temp::<egui::Vec2>(pan_id))
        .unwrap_or_else(|| egui::vec2(f32::from(saved_pan.0), f32::from(saved_pan.1)));

    let custom = state.splash_gif().cloned();

    let mut preview_visible = state.show_splash_preview();
    if widgets::toggle(ui, "Show preview", &mut preview_visible) {
        state.set_show_splash_preview(preview_visible);
    }
    ui.add_space(4.0);
    if preview_visible {
        widgets::caption(
            ui,
            if custom.is_some() {
                "Pinch to zoom, drag to move."
            } else {
                "Pinch to resize."
            },
        );
        ui.add_space(8.0);
        splash_preview(
            ui,
            custom.as_ref().map(|bytes| bytes.as_slice()),
            &mut scale,
            &mut zoom,
            &mut pan,
            scale_min..=scale_max,
            zoom_min..=zoom_max,
        );
        ui.add_space(10.0);
    } else {
        ui.add_space(6.0);
    }

    let scale_changed = (scale - 100.0).abs() >= 0.5;
    if slider_field(ui, "Size", &mut scale, scale_min..=scale_max, scale_changed) {
        scale = 100.0;
    }

    if custom.is_some() {
        ui.add_space(8.0);
        let picture_changed = (zoom - 100.0).abs() >= 0.5 || pan != egui::Vec2::ZERO;
        if slider_field(
            ui,
            "Picture zoom",
            &mut zoom,
            zoom_min..=zoom_max,
            picture_changed,
        ) {
            zoom = 100.0;
            pan = egui::Vec2::ZERO;
        }
    }

    let scale_percent = scale.round().clamp(scale_min, scale_max) as u8;
    let zoom_percent = zoom.round().clamp(zoom_min, zoom_max) as u8;
    let pan_percent = (
        pan.x.round().clamp(-100.0, 100.0) as i16,
        pan.y.round().clamp(-100.0, 100.0) as i16,
    );
    let interacting = ui.input(|input| input.pointer.any_down() || input.any_touches());
    if interacting {
        ui.data_mut(|data| {
            data.insert_temp(scale_id, scale);
            data.insert_temp(zoom_id, zoom);
            data.insert_temp(pan_id, pan);
        });
    } else {
        if scale_percent != saved_scale {
            state.set_splash_scale(scale_percent);
        }
        if zoom_percent != saved_zoom {
            state.set_splash_zoom(zoom_percent);
        }
        if pan_percent != saved_pan {
            state.set_splash_pan(pan_percent.0, pan_percent.1);
        }
        ui.data_mut(|data| {
            data.remove::<f32>(scale_id);
            data.remove::<f32>(zoom_id);
            data.remove::<egui::Vec2>(pan_id);
        });
    }
}

/// A percent control: label and value on top, then a full-width track between
/// 5% step buttons. Shows a "Reset" link when `can_reset`; returns true when
/// it is tapped.
fn slider_field(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    can_reset: bool,
) -> bool {
    let (min, max) = (*range.start(), *range.end());
    let mut reset = false;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(theme::font_semi(13.5))
                .color(theme::text_strong()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(format!("{}%", value.round() as u16))
                    .font(theme::font_semi(14.0))
                    .color(theme::text_strong()),
            );
            if can_reset {
                ui.add_space(10.0);
                let link = ui
                    .add(
                        egui::Label::new(
                            egui::RichText::new("Reset")
                                .font(theme::font_semi(13.0))
                                .color(theme::primary()),
                        )
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                reset = link.clicked();
            }
        });
    });
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        if theme::small_button(ui, "−") {
            *value = ((*value / 5.0).ceil() * 5.0 - 5.0).max(min);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::small_button(ui, "+") {
                *value = ((*value / 5.0).floor() * 5.0 + 5.0).min(max);
            }
            let width = ui.available_width().max(60.0);
            slider_track(ui, value, min, max, width);
        });
    });
    reset
}

/// Rounded track with a filled portion and a draggable knob.
fn slider_track(ui: &mut Ui, value: &mut f32, min: f32, max: f32, width: f32) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, theme::TOUCH),
        egui::Sense::click_and_drag(),
    );
    let radius = 11.0;
    let left = rect.left() + radius;
    let right = rect.right() - radius;
    if let Some(pos) = response.interact_pointer_pos() {
        let t = ((pos.x - left) / (right - left)).clamp(0.0, 1.0);
        *value = (min + t * (max - min)).round();
    }
    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let knob_x = left + (right - left) * t;
    let y = rect.center().y;
    let painter = ui.painter();
    let track = egui::Rect::from_min_max(egui::pos2(left, y - 3.0), egui::pos2(right, y + 3.0));
    painter.rect_filled(track, 3.0, theme::divider());
    let filled = egui::Rect::from_min_max(track.min, egui::pos2(knob_x, track.max.y));
    painter.rect_filled(filled, 3.0, theme::primary());
    let knob_radius = if response.dragged() {
        radius + 2.0
    } else {
        radius
    };
    painter.circle(
        egui::pos2(knob_x, y),
        knob_radius,
        theme::primary(),
        egui::Stroke::new(3.0, theme::surface()),
    );
}

/// A phone-shaped miniature of the Attendance page splash, drawn with the
/// real painter at the real page's proportions so changes look exactly as they
/// will there. Pinching adjusts the custom picture's zoom (or the size of the
/// bundled animation); dragging positions a zoomed custom picture.
#[allow(clippy::too_many_arguments)]
fn splash_preview(
    ui: &mut Ui,
    custom: Option<&[u8]>,
    scale: &mut f32,
    image_zoom: &mut f32,
    pan: &mut egui::Vec2,
    scale_range: std::ops::RangeInclusive<f32>,
    zoom_range: std::ops::RangeInclusive<f32>,
) {
    let stage = super::dance::stage_size(ui.ctx());
    let available = ui.available_width().max(1.0);
    let mut width = (available * 0.6).clamp(120.0, 240.0);
    let mut height = width * stage.y / stage.x.max(1.0);
    if height > 360.0 {
        width *= 360.0 / height;
        height = 360.0;
    }
    let (slot, _) =
        ui.allocate_exact_size(egui::vec2(available, height + 16.0), egui::Sense::hover());
    let screen = egui::Rect::from_center_size(slot.center(), egui::vec2(width, height));
    let can_pan = custom.is_some() && *image_zoom > 100.5;
    let sense = if can_pan {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(screen, ui.scope_id().with("splash_preview"), sense);

    if response.contains_pointer() {
        let pinch = ui.input(|input| input.zoom_delta());
        if (pinch - 1.0).abs() > f32::EPSILON {
            if custom.is_some() {
                *image_zoom = (*image_zoom * pinch).clamp(*zoom_range.start(), *zoom_range.end());
            } else {
                *scale = (*scale * pinch).clamp(*scale_range.start(), *scale_range.end());
            }
        }
    }

    if can_pan && response.dragged() {
        let delta = ui.input(|input| input.pointer.delta());
        let zoom = (*image_zoom / 100.0).max(1.0);
        let slack = super::dance::pan_slack(zoom);
        if slack > f32::EPSILON {
            // Dragging the picture right moves the visible window left, so the crop centre follows the opposite direction.
            let uv_x = -delta.x / screen.width().max(1.0) / zoom;
            let uv_y = -delta.y / screen.height().max(1.0) / zoom;
            pan.x = (pan.x + uv_x / slack * 100.0).clamp(-100.0, 100.0);
            pan.y = (pan.y + uv_y / slack * 100.0).clamp(-100.0, 100.0);
        }
    }

    let scene = super::dance::Scene {
        accent: theme::primary(),
        working: false,
        speed: 1.0,
        scale: *scale / 100.0,
        image_zoom: *image_zoom / 100.0,
        pan: *pan / 100.0,
        zoom: width / stage.x.max(1.0),
    };
    super::dance::paint(ui, screen, &scene, custom);
    // Bezel drawn on top so its rounded inner edge hides the square corners of the painted splash.
    ui.painter().rect_stroke(
        screen.expand(5.0),
        egui::CornerRadius::same(18),
        egui::Stroke::new(9.0, egui::Color32::from_gray(28)),
        egui::StrokeKind::Inside,
    );
    ui.ctx().request_repaint();
}

/// Color themes as a three-column grid of tiles. Returns the tapped theme.
fn theme_grid(ui: &mut Ui, current: &str) -> Option<(&'static str, &'static str)> {
    const COLUMNS: usize = 3;
    const GAP: f32 = 8.0;
    let width = ui.available_width().max(1.0);
    let tile_width = ((width - GAP * (COLUMNS as f32 - 1.0)) / COLUMNS as f32).max(60.0);
    let mut chosen = None;
    for chunk in crate::color_themes::THEMES.chunks(COLUMNS) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for candidate in chunk {
                if theme_tile(ui, candidate, candidate.id == current, tile_width) {
                    chosen = Some((candidate.id, candidate.name));
                }
            }
        });
        ui.add_space(GAP - ui.spacing().item_spacing.y);
    }
    chosen
}

/// One selectable theme: a split light/dark swatch above the name, outlined
/// in the accent when selected. Painted directly so the whole tile is one tap
/// target.
fn theme_tile(
    ui: &mut Ui,
    candidate: &crate::color_themes::ThemePalette,
    selected: bool,
    width: f32,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 84.0), egui::Sense::click());
    let painter = ui.painter();
    let radius = egui::CornerRadius::same(theme::RADIUS_CONTROL);
    painter.rect_filled(
        rect,
        radius,
        if selected {
            theme::primary_tint()
        } else if response.hovered() {
            theme::surface_alt()
        } else {
            theme::surface()
        },
    );
    painter.rect_stroke(
        rect,
        radius,
        if selected {
            egui::Stroke::new(2.0, theme::primary())
        } else {
            egui::Stroke::new(1.0, theme::divider())
        },
        egui::StrokeKind::Inside,
    );

    let (light, dark) = match (candidate.light, candidate.dark) {
        (Some(light), Some(dark)) => (light.primary, dark.primary),
        _ => (theme::Palette::LIGHT.primary, theme::Palette::DARK.primary),
    };
    let swatch = egui::Rect::from_min_max(
        rect.min + egui::vec2(10.0, 10.0),
        egui::pos2(rect.right() - 10.0, rect.top() + 36.0),
    );
    let half = swatch.width() / 2.0;
    let left = egui::Rect::from_min_size(swatch.min, egui::vec2(half, swatch.height()));
    let right = egui::Rect::from_min_size(
        egui::pos2(swatch.center().x, swatch.top()),
        egui::vec2(half, swatch.height()),
    );
    painter.rect_filled(
        left,
        egui::CornerRadius {
            nw: 8,
            sw: 8,
            ne: 0,
            se: 0,
        },
        light,
    );
    painter.rect_filled(
        right,
        egui::CornerRadius {
            nw: 0,
            sw: 0,
            ne: 8,
            se: 8,
        },
        dark,
    );

    let name_color = if selected {
        theme::primary_text()
    } else {
        theme::text_strong()
    };
    let name_width = rect.width() - 12.0;
    let mut job = egui::text::LayoutJob::simple(
        candidate.name.to_owned(),
        theme::font_semi(12.0),
        name_color,
        name_width,
    );
    job.halign = egui::Align::Center;
    job.wrap.max_rows = 2;
    let name = painter.layout_job(job);
    let name_pos = egui::pos2(
        rect.center().x,
        (swatch.bottom() + rect.bottom()) / 2.0 - name.size().y / 2.0,
    );
    painter.galley(name_pos, name, theme::text_strong());

    if selected {
        let center = egui::pos2(swatch.right() - 2.0, swatch.top() + 2.0);
        painter.circle_filled(center, 9.0, theme::primary());
        painter.add(egui::Shape::line(
            vec![
                center + egui::vec2(-4.0, 0.0),
                center + egui::vec2(-1.0, 3.0),
                center + egui::vec2(4.0, -2.8),
            ],
            egui::Stroke::new(1.8, theme::on_primary()),
        ));
    }

    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}
