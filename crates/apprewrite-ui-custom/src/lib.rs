//! Opt-in custom screen example.
//!
//! The crate links only against the transport-neutral API, the application
//! service, the visual language, the override contract, and egui. It has no
//! dependency on the app shell, platform layer, or core runtime.

use egui::Ui;

use apprewrite_api::Screen;
use apprewrite_theme as theme;
use apprewrite_ui_contract::{OverrideRegistry, ScreenOverride, ScreenResult, UiContext};

/// Register this crate's composite override with the app-owned registry.
pub fn register(registry: &mut OverrideRegistry) {
    registry.push(CustomScreens);
}

/// One composite override. It claims `Screen::Exams` and declines every other
/// route so the app's default body still renders.
struct CustomScreens;

impl ScreenOverride for CustomScreens {
    fn render_screen(
        &mut self,
        screen: &Screen,
        ui: &mut Ui,
        cx: &mut UiContext<'_>,
    ) -> ScreenResult {
        if !matches!(screen, Screen::Exams) {
            return ScreenResult::Declined;
        }

        cx.service.auto_load_exams();
        let result = cx.service.exam_result();
        let palette = cx.palette;

        theme::card().show(ui, |ui| {
            ui.label(
                egui::RichText::new(&result.career)
                    .font(theme::font_bold(21.0))
                    .color(palette.text_strong),
            );
            if !result.program.is_empty() {
                theme::muted_text(ui, &result.program);
            }
            if !result.exam_date.is_empty() {
                theme::muted_text(ui, format!("Exam period: {}", result.exam_date));
            }

            ui.add_space(theme::SPACE_SM);
            ui.horizontal_wrapped(|ui| {
                metric(ui, "Current GPA", &result.curr_gpa, &palette);
                metric(ui, "Cumulative GPA", &result.cum_gpa, &palette);
                metric(ui, "Graduating GPA", &result.grad_gpa, &palette);
            });
        });

        ui.add_space(theme::SPACE_MD);
        theme::section(ui, "Module results");

        if result.modules.is_empty() {
            theme::muted_text(ui, "No exam results available yet.");
        } else {
            theme::card().show(ui, |ui| {
                for (index, module) in result.modules.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(theme::SPACE_XS);
                        ui.separator();
                        ui.add_space(theme::SPACE_XS);
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(&module.name)
                                .font(theme::font_semi(14.0))
                                .color(palette.text_strong),
                        );
                        if !module.code.is_empty() {
                            theme::muted_text(ui, &module.code);
                        }
                        ui.colored_label(palette.primary_text, &module.grade);
                    });
                }
            });
        }

        ScreenResult::Rendered
    }
}

fn metric(ui: &mut Ui, label: &str, value: &str, palette: &theme::Palette) {
    ui.vertical(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(theme::font_body(12.0))
                .color(palette.muted),
        );
        ui.label(
            egui::RichText::new(value)
                .font(theme::font_semi(20.0))
                .color(palette.primary),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_state(tag: &str) -> apprewrite_service::AppState {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-ui-custom-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        apprewrite_service::AppState::new(Some(dir))
    }

    #[test]
    fn custom_palette_reaches_the_custom_ui_context() {
        let custom_primary = egui::Color32::from_rgb(0x12, 0x34, 0x56);
        let ctx = egui::Context::default();
        theme::apply_custom(
            &ctx,
            theme::ThemePreference::Light,
            None,
            theme::CustomPalette {
                light: theme::PaletteOverrides {
                    primary: Some(custom_primary),
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        let mut state = fresh_state("palette");
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(430.0, 900.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let mut cx = UiContext {
                service: &mut state,
                palette: theme::palette(),
            };
            assert_eq!(cx.palette.primary, custom_primary);
            let mut screens = CustomScreens;
            let result = screens.render_screen(&Screen::Exams, ui, &mut cx);
            assert_eq!(result, ScreenResult::Rendered);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn register_adds_the_composite_override() {
        let mut registry = OverrideRegistry::new();
        register(&mut registry);
        assert!(!registry.is_empty());
    }

    #[test]
    fn manifest_has_no_app_core_or_platform_dependency() {
        let manifest = include_str!("../Cargo.toml");
        for forbidden in ["apprewrite-app", "apprewrite-core", "apprewrite-platform"] {
            assert!(
                !manifest
                    .lines()
                    .any(|line| line.trim_start().starts_with(forbidden)),
                "custom UI must not depend directly on {forbidden}"
            );
        }
    }
}
