//! Ordered screen-override contract shared by the NPGo app and custom UI.
//!
//! This crate depends only on the transport-neutral API, the application
//! service, the visual language, and egui. It must not depend on the app,
//! platform, or core crates: the optional custom UI links against this contract
//! instead of the app.

use apprewrite_api::Screen;
use apprewrite_service::AppState;
use egui::Ui;

/// Mutable host context handed to a screen override for one frame.
pub struct UiContext<'a> {
    pub service: &'a mut AppState,
    /// Snapshot of the active palette for this frame. Custom screens can read
    /// this instead of relying on the thread-local theme accessors, and it
    /// changes with both light/dark and host-supplied custom palettes.
    pub palette: apprewrite_theme::Palette,
}

/// Outcome of an override's attempt at a screen body.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum ScreenResult {
    /// This override does not claim the screen. It must not have drawn or
    /// issued commands.
    Declined,
    /// The body is complete; no later override or default body runs.
    Rendered,
    /// The body is complete and the app performs this navigation exactly once.
    Navigate(Screen),
}

/// Replaces a screen body, not app chrome.
pub trait ScreenOverride: 'static {
    fn render_screen(
        &mut self,
        screen: &Screen,
        ui: &mut Ui,
        cx: &mut UiContext<'_>,
    ) -> ScreenResult;
}

/// Ordered set of screen overrides owned by the application shell.
#[derive(Default)]
pub struct OverrideRegistry {
    overrides: Vec<Box<dyn ScreenOverride>>,
}

impl OverrideRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an override. Registration order is the dispatch order.
    pub fn push(&mut self, override_: impl ScreenOverride) {
        self.overrides.push(Box::new(override_));
    }

    pub fn is_empty(&self) -> bool {
        self.overrides.is_empty()
    }

    /// Tries overrides in registration order. The first non-`Declined` result
    /// wins and stops dispatch. Only when every override declines does
    /// `default` run. A [`ScreenResult::Navigate`] destination, or an `Option`
    /// returned by `default`, is navigated exactly once here.
    ///
    /// Overrides receive the live service and the current frame's `Ui`; no view
    /// data is cloned and panics are not caught.
    pub fn dispatch(
        &mut self,
        screen: &Screen,
        ui: &mut Ui,
        cx: &mut UiContext<'_>,
        default: impl FnOnce(&Screen, &mut Ui, &mut UiContext<'_>) -> Option<Screen>,
    ) {
        for override_ in &mut self.overrides {
            match override_.render_screen(screen, ui, cx) {
                ScreenResult::Declined => {}
                ScreenResult::Rendered => return,
                ScreenResult::Navigate(destination) => {
                    cx.service.navigate(destination);
                    return;
                }
            }
        }

        if let Some(destination) = default(screen, ui, cx) {
            cx.service.navigate(destination);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    struct Probe {
        result: ScreenResult,
        calls: Rc<Cell<usize>>,
    }

    impl ScreenOverride for Probe {
        fn render_screen(
            &mut self,
            _screen: &Screen,
            _ui: &mut Ui,
            _cx: &mut UiContext<'_>,
        ) -> ScreenResult {
            self.calls.set(self.calls.get() + 1);
            self.result.clone()
        }
    }

    fn counter() -> Rc<Cell<usize>> {
        Rc::new(Cell::new(0))
    }

    fn fresh_state(tag: &str) -> AppState {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("apprewrite-ui-contract-{tag}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        AppState::new(Some(dir))
    }

    fn run_dispatch(
        registry: &mut OverrideRegistry,
        state: &mut AppState,
        screen: Screen,
        default_calls: &Rc<Cell<usize>>,
        default_next: Option<Screen>,
    ) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(430.0, 900.0),
            )),
            ..Default::default()
        };
        let default_calls = Rc::clone(default_calls);
        let mut output = ctx.run_ui(input, |ui| {
            let mut cx = UiContext {
                service: &mut *state,
                palette: apprewrite_theme::palette(),
            };
            let next = default_next.clone();
            let calls = Rc::clone(&default_calls);
            registry.dispatch(&screen, ui, &mut cx, move |_, _, _| {
                calls.set(calls.get() + 1);
                next
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn empty_registry_calls_default_once() {
        let mut registry = OverrideRegistry::new();
        let mut state = fresh_state("empty");
        let default_calls = counter();

        run_dispatch(
            &mut registry,
            &mut state,
            Screen::Home,
            &default_calls,
            None,
        );

        assert!(registry.is_empty());
        assert_eq!(default_calls.get(), 1);
        assert_eq!(state.screen(), &Screen::Login);
    }

    #[test]
    fn empty_registry_navigates_the_default_result_once() {
        let mut registry = OverrideRegistry::new();
        let mut state = fresh_state("default-nav");
        state.set_screen_fixture(Screen::Home);
        let default_calls = counter();

        run_dispatch(
            &mut registry,
            &mut state,
            Screen::Home,
            &default_calls,
            Some(Screen::Settings),
        );

        assert_eq!(default_calls.get(), 1);
        assert_eq!(state.screen(), &Screen::Settings);
        assert_eq!(state.history(), &[Screen::Home]);
    }

    #[test]
    fn all_declines_call_default_once() {
        let mut registry = OverrideRegistry::new();
        let first = counter();
        let second = counter();
        registry.push(Probe {
            result: ScreenResult::Declined,
            calls: Rc::clone(&first),
        });
        registry.push(Probe {
            result: ScreenResult::Declined,
            calls: Rc::clone(&second),
        });
        let mut state = fresh_state("declines");
        let default_calls = counter();

        run_dispatch(
            &mut registry,
            &mut state,
            Screen::Exams,
            &default_calls,
            None,
        );

        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 1);
        assert_eq!(default_calls.get(), 1);
        assert_eq!(state.screen(), &Screen::Login);
    }

    #[test]
    fn first_rendered_stops_later_overrides_and_default() {
        let mut registry = OverrideRegistry::new();
        let first = counter();
        let second = counter();
        registry.push(Probe {
            result: ScreenResult::Rendered,
            calls: Rc::clone(&first),
        });
        registry.push(Probe {
            result: ScreenResult::Navigate(Screen::Balance),
            calls: Rc::clone(&second),
        });
        let mut state = fresh_state("rendered");
        let default_calls = counter();

        run_dispatch(
            &mut registry,
            &mut state,
            Screen::Exams,
            &default_calls,
            Some(Screen::Balance),
        );

        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 0);
        assert_eq!(default_calls.get(), 0);
        assert_eq!(state.screen(), &Screen::Login);
    }

    #[test]
    fn first_navigate_stops_later_overrides_and_default_once() {
        let mut registry = OverrideRegistry::new();
        let first = counter();
        let second = counter();
        registry.push(Probe {
            result: ScreenResult::Navigate(Screen::Settings),
            calls: Rc::clone(&first),
        });
        registry.push(Probe {
            result: ScreenResult::Navigate(Screen::Balance),
            calls: Rc::clone(&second),
        });
        let mut state = fresh_state("navigate");
        state.set_screen_fixture(Screen::Home);
        let default_calls = counter();

        run_dispatch(
            &mut registry,
            &mut state,
            Screen::Exams,
            &default_calls,
            Some(Screen::Balance),
        );

        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 0);
        assert_eq!(default_calls.get(), 0);
        assert_eq!(state.screen(), &Screen::Settings);
        assert_eq!(state.history(), &[Screen::Home]);
    }

    #[test]
    fn registration_order_is_stable() {
        let mut registry = OverrideRegistry::new();
        let first = counter();
        let second = counter();
        registry.push(Probe {
            result: ScreenResult::Navigate(Screen::Settings),
            calls: Rc::clone(&first),
        });
        registry.push(Probe {
            result: ScreenResult::Navigate(Screen::Balance),
            calls: Rc::clone(&second),
        });
        let mut state = fresh_state("order");
        state.set_screen_fixture(Screen::Home);
        let default_calls = counter();

        run_dispatch(
            &mut registry,
            &mut state,
            Screen::Exams,
            &default_calls,
            None,
        );

        assert_eq!(first.get(), 1);
        assert_eq!(second.get(), 0);
        assert_eq!(state.screen(), &Screen::Settings);
    }
}
