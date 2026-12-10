//! NPGo visual language: brand palette, typography and shared surfaces.
//!
//! The redesign pairs a near-black purple canvas with deep cards, lavender
//! borders, a `#5B3FC4` hero accent and a `#F5C451` active accent. Plus Jakarta
//! Sans provides the bundled typography and a coherent light palette uses the same
//! semantic roles.
//!
//! Colours are resolved per thread at draw time. Screens ask for named
//! accessors (`theme::text()`, `theme::card_color()`, …) instead of referring
//! to constants, so changing the appearance preference swaps every custom
//! surface without rebuilding the UI or reinstalling fonts.
//!
//! This crate owns only the stateless visual language. The persisted theme
//! choice and the platform dark-mode signal are supplied by the host app so no
//! NPGo crate (API, service, platform, core or app) is a dependency here.

use std::cell::Cell;
use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke, Style,
    TextStyle, Theme, Vec2, Visuals,
};

/// Appearance preference owned by the theme boundary. The app maps its
/// persisted API theme choice onto this type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

/// Every brand, surface and status colour used by the UI. The active variant
/// lives in a thread-local so the main-thread renderer and each test thread are
/// isolated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub primary: Color32,
    pub primary_pressed: Color32,
    pub secondary: Color32,
    pub on_secondary: Color32,
    pub primary_soft: Color32,
    /// Deep brand surface used inside the eCard, distinct from accent text.
    pub primary_deep: Color32,
    /// Accent text/icon colour that stays readable on tint and card surfaces.
    pub primary_text: Color32,
    pub primary_tint: Color32,
    pub primary_tint_deep: Color32,
    pub background: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub text: Color32,
    pub text_strong: Color32,
    pub muted: Color32,
    pub divider: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub info: Color32,
    /// Foreground for controls filled with the solid brand colour.
    pub on_primary: Color32,
    dark: bool,
}

impl Palette {
    /// Brand fill for the Home preview and its light detail text.
    pub fn hero_fill(self) -> Color32 {
        if self.dark || contrast_ratio(self.primary, self.primary_soft) < 4.5 {
            self.primary_deep
        } else {
            self.primary
        }
    }

    pub const LIGHT: Self = Self {
        primary: Color32::from_rgb(0x5b, 0x3f, 0xc4),
        primary_pressed: Color32::from_rgb(0x43, 0x2b, 0x98),
        secondary: Color32::WHITE,
        on_secondary: Color32::from_rgb(0x2b, 0x24, 0x3b),
        primary_soft: Color32::from_rgb(0xe4, 0xdb, 0xff),
        primary_deep: Color32::from_rgb(0x43, 0x2b, 0x98),
        primary_text: Color32::from_rgb(0x49, 0x32, 0x9f),
        primary_tint: Color32::from_rgb(0xee, 0xe9, 0xfc),
        primary_tint_deep: Color32::from_rgb(0xde, 0xd5, 0xf7),
        background: Color32::from_rgb(0xf7, 0xf5, 0xfc),
        surface: Color32::from_rgb(0xff, 0xff, 0xff),
        surface_alt: Color32::from_rgb(0xfc, 0xfa, 0xff),
        text: Color32::from_rgb(0x2b, 0x24, 0x3b),
        text_strong: Color32::from_rgb(0x19, 0x14, 0x27),
        muted: Color32::from_rgb(0x69, 0x61, 0x7e),
        divider: Color32::from_rgb(0xe4, 0xde, 0xef),
        accent: Color32::from_rgb(0xf5, 0xc4, 0x51),
        accent_text: Color32::from_rgb(0x64, 0x43, 0x00),
        success: Color32::from_rgb(0x12, 0x7a, 0x4b),
        warning: Color32::from_rgb(0x9a, 0x5d, 0x08),
        danger: Color32::from_rgb(0xa9, 0x2e, 0x3d),
        info: Color32::from_rgb(0x16, 0x6d, 0x91),
        on_primary: Color32::WHITE,
        dark: false,
    };

    /// The dark palette mirrors the redesign's purple-tinted neutrals: a
    /// near-black canvas, deep surface surfaces and quiet lavender borders.
    pub const DARK: Self = Self {
        // Slightly lighter than the light-theme brand purple so primary icons
        // and spinners clear the 3:1 non-text contrast floor on the near-black
        // canvas while the fill still reads as NPGo purple.
        primary: Color32::from_rgb(0x63, 0x47, 0xcc),
        primary_pressed: Color32::from_rgb(0x43, 0x2b, 0x98),
        secondary: Color32::from_rgb(0x1a, 0x17, 0x27),
        on_secondary: Color32::WHITE,
        primary_soft: Color32::from_rgb(0xe4, 0xdb, 0xff),
        primary_deep: Color32::from_rgb(0x43, 0x2b, 0x98),
        primary_text: Color32::from_rgb(0xe4, 0xdb, 0xff),
        primary_tint: Color32::from_rgb(0x26, 0x21, 0x40),
        primary_tint_deep: Color32::from_rgb(0x38, 0x30, 0x5d),
        background: Color32::from_rgb(0x0f, 0x0d, 0x18),
        surface: Color32::from_rgb(0x1a, 0x17, 0x27),
        surface_alt: Color32::from_rgb(0x21, 0x1d, 0x31),
        text: Color32::from_rgb(0xf2, 0xee, 0xff),
        text_strong: Color32::from_rgb(0xf2, 0xee, 0xff),
        muted: Color32::from_rgb(0xb4, 0xae, 0xcd),
        divider: Color32::from_rgb(0x2a, 0x25, 0x40),
        accent: Color32::from_rgb(0xf5, 0xc4, 0x51),
        // Near-black brown keeps solid accent chips readable in both themes.
        accent_text: Color32::from_rgb(0x33, 0x22, 0x00),
        success: Color32::from_rgb(0x3d, 0xd6, 0x8c),
        warning: Color32::from_rgb(0xf0, 0xa9, 0x3b),
        danger: Color32::from_rgb(0xff, 0x6b, 0x7a),
        info: Color32::from_rgb(0x5b, 0xc8, 0xf0),
        on_primary: Color32::WHITE,
        dark: true,
    };

    pub fn primary_action_text(&self, pressed: bool) -> Color32 {
        readable_on(
            if pressed {
                self.primary_pressed
            } else {
                self.primary
            },
            self.on_primary,
        )
    }

    pub fn secondary_action_text(&self) -> Color32 {
        readable_on(self.secondary, self.on_secondary)
    }
}

/// Per-theme overrides for a custom palette. Every role is optional; omitted
/// roles keep the brand default. This is what lets a custom colour theme reuse
/// all existing widgets without replacing them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaletteOverrides {
    pub primary: Option<Color32>,
    pub primary_pressed: Option<Color32>,
    pub secondary: Option<Color32>,
    pub on_secondary: Option<Color32>,
    pub primary_soft: Option<Color32>,
    pub primary_deep: Option<Color32>,
    pub primary_text: Option<Color32>,
    pub primary_tint: Option<Color32>,
    pub primary_tint_deep: Option<Color32>,
    pub background: Option<Color32>,
    pub surface: Option<Color32>,
    pub surface_alt: Option<Color32>,
    pub text: Option<Color32>,
    pub text_strong: Option<Color32>,
    pub muted: Option<Color32>,
    pub divider: Option<Color32>,
    pub accent: Option<Color32>,
    pub accent_text: Option<Color32>,
    pub success: Option<Color32>,
    pub warning: Option<Color32>,
    pub danger: Option<Color32>,
    pub info: Option<Color32>,
    pub on_primary: Option<Color32>,
}

impl PaletteOverrides {
    pub fn is_empty(&self) -> bool {
        self.primary.is_none()
            && self.primary_pressed.is_none()
            && self.secondary.is_none()
            && self.on_secondary.is_none()
            && self.primary_soft.is_none()
            && self.primary_deep.is_none()
            && self.primary_text.is_none()
            && self.primary_tint.is_none()
            && self.primary_tint_deep.is_none()
            && self.background.is_none()
            && self.surface.is_none()
            && self.surface_alt.is_none()
            && self.text.is_none()
            && self.text_strong.is_none()
            && self.muted.is_none()
            && self.divider.is_none()
            && self.accent.is_none()
            && self.accent_text.is_none()
            && self.success.is_none()
            && self.warning.is_none()
            && self.danger.is_none()
            && self.info.is_none()
            && self.on_primary.is_none()
    }

    pub fn resolve(self, theme: Theme) -> Palette {
        let mut palette = match theme {
            Theme::Light => Palette::LIGHT,
            Theme::Dark => Palette::DARK,
        };
        palette.primary_pressed = self
            .primary_pressed
            .or(self.primary)
            .unwrap_or(palette.primary_pressed);
        palette.secondary = self.secondary.or(self.surface).unwrap_or(palette.secondary);
        palette.on_secondary = self
            .on_secondary
            .or(self.text)
            .unwrap_or(palette.on_secondary);
        if let Some(value) = self.primary {
            palette.primary = value;
        }
        if let Some(value) = self.primary_soft {
            palette.primary_soft = value;
        }
        if let Some(value) = self.primary_deep {
            palette.primary_deep = value;
        }
        if let Some(value) = self.primary_text {
            palette.primary_text = value;
        }
        if let Some(value) = self.primary_tint {
            palette.primary_tint = value;
        }
        if let Some(value) = self.primary_tint_deep {
            palette.primary_tint_deep = value;
        }
        if let Some(value) = self.background {
            palette.background = value;
        }
        if let Some(value) = self.surface {
            palette.surface = value;
        }
        if let Some(value) = self.surface_alt {
            palette.surface_alt = value;
        }
        if let Some(value) = self.text {
            palette.text = value;
        }
        if let Some(value) = self.text_strong {
            palette.text_strong = value;
        }
        if let Some(value) = self.muted {
            palette.muted = value;
        }
        if let Some(value) = self.divider {
            palette.divider = value;
        }
        if let Some(value) = self.accent {
            palette.accent = value;
        }
        if let Some(value) = self.accent_text {
            palette.accent_text = value;
        }
        if let Some(value) = self.success {
            palette.success = value;
        }
        if let Some(value) = self.warning {
            palette.warning = value;
        }
        if let Some(value) = self.danger {
            palette.danger = value;
        }
        if let Some(value) = self.info {
            palette.info = value;
        }
        if let Some(value) = self.on_primary {
            palette.on_primary = value;
        }
        palette
    }
}

/// A custom palette split by theme. Light and dark are independent so a host
/// can tune each variant without rebuilding the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CustomPalette {
    pub light: PaletteOverrides,
    pub dark: PaletteOverrides,
}

thread_local! {
    static ACTIVE_PALETTE: Cell<Palette> = const { Cell::new(Palette::LIGHT) };
    static PALETTE_VERSION: Cell<u64> = const { Cell::new(0) };
}

pub fn palette() -> Palette {
    ACTIVE_PALETTE.with(Cell::get)
}

fn set_palette(palette: Palette) {
    ACTIVE_PALETTE.with(|active| {
        if active.get() != palette {
            active.set(palette);
            PALETTE_VERSION.with(|version| version.set(version.get().wrapping_add(1)));
        }
    });
}

/// Monotonic, thread-local marker for the active palette. Hosts can compare it
/// across frames to notice a custom palette change even when the light/dark
/// choice did not change.
pub fn palette_version() -> u64 {
    PALETTE_VERSION.with(Cell::get)
}

pub fn is_dark() -> bool {
    palette().dark
}

pub fn primary() -> Color32 {
    palette().primary
}
pub fn primary_soft() -> Color32 {
    palette().primary_soft
}
pub fn primary_deep() -> Color32 {
    palette().primary_deep
}
pub fn primary_text() -> Color32 {
    palette().primary_text
}
pub fn primary_tint() -> Color32 {
    palette().primary_tint
}
pub fn primary_tint_deep() -> Color32 {
    palette().primary_tint_deep
}
pub fn background() -> Color32 {
    palette().background
}
pub fn surface() -> Color32 {
    palette().surface
}
pub fn surface_alt() -> Color32 {
    palette().surface_alt
}
pub fn text() -> Color32 {
    palette().text
}
pub fn text_strong() -> Color32 {
    palette().text_strong
}
pub fn muted() -> Color32 {
    palette().muted
}
pub fn divider() -> Color32 {
    palette().divider
}
pub fn accent() -> Color32 {
    palette().accent
}
pub fn accent_text() -> Color32 {
    palette().accent_text
}
pub fn success() -> Color32 {
    palette().success
}
pub fn warning() -> Color32 {
    palette().warning
}
pub fn danger() -> Color32 {
    palette().danger
}
pub fn info() -> Color32 {
    palette().info
}
pub fn on_primary() -> Color32 {
    palette().on_primary
}

/// Compatibility aliases. New code should use the semantic role names above;
/// these keep third-party screens and older custom UIs compiling while they
/// migrate.
#[deprecated(note = "use primary()")]
pub fn purple() -> Color32 {
    primary()
}
#[deprecated(note = "use primary_soft()")]
pub fn purple_light() -> Color32 {
    primary_soft()
}
#[deprecated(note = "use primary_deep()")]
pub fn purple_deep() -> Color32 {
    primary_deep()
}
#[deprecated(note = "use primary_text()")]
pub fn purple_dark() -> Color32 {
    primary_text()
}
#[deprecated(note = "use primary_tint()")]
pub fn tint() -> Color32 {
    primary_tint()
}
#[deprecated(note = "use primary_tint_deep()")]
pub fn tint_deep() -> Color32 {
    primary_tint_deep()
}
#[deprecated(note = "use surface()")]
pub fn card_color() -> Color32 {
    surface()
}
#[deprecated(note = "use accent()")]
pub fn gold() -> Color32 {
    accent()
}
#[deprecated(note = "use accent_text()")]
pub fn gold_dark() -> Color32 {
    accent_text()
}
#[deprecated(note = "use accent_on_tint()")]
pub fn gold_on_tint() -> Color32 {
    accent_on_tint()
}

/// Foreground for a translucent accent chip. Light theme keeps the dark label;
/// the dark theme needs the bright accent itself so the chip never turns muddy.
pub fn accent_on_tint() -> Color32 {
    if is_dark() { accent() } else { accent_text() }
}

/// Font family used for labels and supporting emphasised text.
pub const FAMILY_MEDIUM: &str = "Plus Jakarta Sans Medium";
/// Font family used for headings, buttons and other emphasised text.
pub const FAMILY_SEMI: &str = "Plus Jakarta Sans SemiBold";
/// Font family used for display copy and numeric emphasis.
pub const FAMILY_BOLD: &str = "Plus Jakarta Sans Bold";

pub const TOUCH: f32 = 48.0;
pub const RADIUS_CARD: u8 = 20;
pub const RADIUS_CONTROL: u8 = 14;
pub const RADIUS_HERO: u8 = 20;
/// Fully rounded chips and pills. `CornerRadius` is an integer pixel value.
pub const RADIUS_PILL: u8 = 255;
pub const NAV_HEIGHT: f32 = 68.0;
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;
/// Content is centred on tablets instead of stretching edge to edge.
pub const MAX_CONTENT_WIDTH: f32 = 760.0;

fn channel_luminance(channel: u8) -> f32 {
    let value = f32::from(channel) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Relative luminance in the sRGB colour space, used only to choose a
/// readable foreground for a filled control.
fn luminance(color: Color32) -> f32 {
    0.2126 * channel_luminance(color.r())
        + 0.7152 * channel_luminance(color.g())
        + 0.0722 * channel_luminance(color.b())
}

/// Text colour for a solid-filled control. Light surfaces keep the body text
/// colour, dark fills use the primary foreground, and an accent fill uses its
/// paired label when it stays legible. For a light fill in a dark theme the
/// body text is light too, so choose the darker of the body/on-primary
/// foregrounds instead of assuming the theme's text colour works.
pub fn text_on(fill: Color32) -> Color32 {
    if fill == accent() && contrast_ratio(fill, accent_text()) >= 4.5 {
        return accent_text();
    }
    let preferred = if luminance(fill) >= 0.5 {
        if luminance(text()) <= luminance(on_primary()) {
            text()
        } else {
            on_primary()
        }
    } else {
        on_primary()
    };
    readable_on(fill, preferred)
}

fn readable_on(fill: Color32, preferred: Color32) -> Color32 {
    if contrast_ratio(fill, preferred) >= 4.5 {
        preferred
    } else if contrast_ratio(fill, Color32::WHITE) >= contrast_ratio(fill, Color32::BLACK) {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_MEDIUM.into()))
}

pub fn font_semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_SEMI.into()))
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_BOLD.into()))
}

pub fn font_body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Install the bundled fonts and image loaders once per egui context. Theme
/// changes never touch this path.
pub fn install(ctx: &egui::Context) {
    let marker = egui::Id::unique("apprewrite-theme-assets-installed");
    if ctx
        .data(|data| data.get_temp::<bool>(marker))
        .unwrap_or(false)
    {
        return;
    }

    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "plus-jakarta-regular".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/PlusJakartaSans-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "plus-jakarta-medium".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/PlusJakartaSans-Medium.ttf"
        ))),
    );
    fonts.font_data.insert(
        "plus-jakarta-semi".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/PlusJakartaSans-SemiBold.ttf"
        ))),
    );
    fonts.font_data.insert(
        "plus-jakarta-bold".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/PlusJakartaSans-Bold.ttf"
        ))),
    );

    // Preserve egui's bundled fallbacks (emoji, arrows, CJK) after Plus Jakarta
    // Sans so UI copy keeps rendering when a glyph is not in the bundled fonts.
    let proportional_fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut proportional = vec!["plus-jakarta-regular".to_owned()];
    proportional.extend(proportional_fallback.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Proportional, proportional);

    let mut medium = vec!["plus-jakarta-medium".to_owned()];
    medium.extend(proportional_fallback.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(FAMILY_MEDIUM.into()), medium);

    let mut semi = vec!["plus-jakarta-semi".to_owned()];
    semi.extend(proportional_fallback.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(FAMILY_SEMI.into()), semi);

    let mut bold = vec!["plus-jakarta-bold".to_owned()];
    bold.extend(proportional_fallback);
    fonts
        .families
        .insert(FontFamily::Name(FAMILY_BOLD.into()), bold);

    ctx.set_fonts(fonts);
    egui_extras::install_image_loaders(ctx);
    ctx.data_mut(|data| data.insert_temp(marker, true));
}

/// Resolve `System` from the host's platform signal, then from egui's reported
/// OS theme, and finally from light. Android has an authoritative
/// `Configuration.uiMode` source because winit reports no system theme there;
/// desktop leaves the platform hint empty and uses egui's raw input.
pub fn resolve_system_theme(reported: Option<Theme>, platform_dark: Option<bool>) -> Theme {
    match platform_dark {
        Some(true) => Theme::Dark,
        Some(false) => Theme::Light,
        None => reported.unwrap_or(Theme::Light),
    }
}

/// Resolve the persisted preference to the theme that should actually be
/// painted. The platform hint only matters for `System`.
pub fn effective_theme(
    ctx: &egui::Context,
    preference: ThemePreference,
    platform_dark: Option<bool>,
) -> Theme {
    match preference {
        ThemePreference::System => resolve_system_theme(ctx.system_theme(), platform_dark),
        ThemePreference::Light => Theme::Light,
        ThemePreference::Dark => Theme::Dark,
    }
}

/// Install assets (once) and swap the active palette, egui visuals and style.
pub fn apply(ctx: &egui::Context, preference: ThemePreference, platform_dark: Option<bool>) {
    apply_custom(ctx, preference, platform_dark, CustomPalette::default());
}

/// Install assets (once) and apply a host-supplied custom palette. Omitted roles
/// fall back to the built-in light/dark palette, so a custom theme only needs to
/// override the colours it actually changes.
pub fn apply_custom(
    ctx: &egui::Context,
    preference: ThemePreference,
    platform_dark: Option<bool>,
    custom: CustomPalette,
) {
    install(ctx);
    let theme = effective_theme(ctx, preference, platform_dark);
    let light = custom.light.resolve(Theme::Light);
    let dark = custom.dark.resolve(Theme::Dark);
    set_palette(if theme == Theme::Dark { dark } else { light });
    ctx.set_theme(theme);

    // Keep both style variants coherent so a popup or a system-theme switch
    // never paints with untuned spacing or stale colours.
    for (variant, palette) in [(Theme::Light, light), (Theme::Dark, dark)] {
        let style = styled(ctx.style_of(variant).as_ref(), visuals(&palette, variant));
        ctx.set_style_of(variant, style);
    }
}

fn styled(base: &Style, visuals: Visuals) -> Style {
    let mut style = base.clone();
    style.wrap_mode = Some(egui::TextWrapMode::Wrap);
    style.spacing.button_padding = Vec2::new(16.0, 12.0);
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.interact_size = Vec2::new(TOUCH, TOUCH);
    style.spacing.icon_width = 20.0;
    style.spacing.icon_width_inner = 12.0;
    style.spacing.indent = 16.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        bar_width: 4.0,
        bar_inner_margin: 2.0,
        bar_outer_margin: 2.0,
        ..style.spacing.scroll
    };
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(24.0, FontFamily::Name(FAMILY_SEMI.into())),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(15.0, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(15.0, FontFamily::Name(FAMILY_SEMI.into())),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(12.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.0, FontFamily::Monospace),
    );
    style.visuals = visuals;
    style
}

fn visuals(palette: &Palette, theme: Theme) -> Visuals {
    let mut visuals = match theme {
        Theme::Dark => Visuals::dark(),
        Theme::Light => Visuals::light(),
    };
    visuals.dark_mode = theme == Theme::Dark;
    visuals.override_text_color = Some(palette.text);
    visuals.weak_text_color = Some(palette.muted);
    visuals.selection.bg_fill = palette.primary_tint_deep;
    visuals.selection.stroke = Stroke::new(1.0, palette.primary_text);
    visuals.hyperlink_color = palette.info;
    visuals.warn_fg_color = palette.warning;
    visuals.error_fg_color = palette.danger;
    visuals.panel_fill = palette.background;
    visuals.window_fill = palette.surface;
    visuals.window_stroke = Stroke::new(1.0, palette.divider);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_CARD);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_CONTROL);
    visuals.window_shadow = shadow(theme == Theme::Dark);
    visuals.popup_shadow = shadow(theme == Theme::Dark);
    visuals.faint_bg_color = palette.surface_alt;
    visuals.extreme_bg_color = palette.surface;
    visuals.text_edit_bg_color = Some(palette.surface);
    visuals.code_bg_color = palette.primary_tint;
    visuals.striped = false;
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
    visuals.image_loading_spinners = true;

    let control = |fill: Color32, stroke: Color32| egui::style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0, stroke),
        corner_radius: CornerRadius::same(RADIUS_CONTROL),
        fg_stroke: Stroke::new(1.0, palette.text),
        expansion: 0.0,
    };
    visuals.widgets.noninteractive = control(palette.surface, palette.divider);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.inactive = control(palette.surface, palette.divider);
    visuals.widgets.hovered = control(palette.primary_tint, palette.primary_tint_deep);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.4, palette.primary_text);
    visuals.widgets.active = control(palette.primary_tint_deep, palette.primary);
    visuals.widgets.active.fg_stroke = Stroke::new(1.4, palette.primary_text);
    visuals.widgets.open = control(palette.primary_tint, palette.primary_tint_deep);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, palette.primary_text);
    visuals
}

fn shadow(dark: bool) -> Shadow {
    Shadow {
        offset: [0, 3],
        blur: if dark { 16 } else { 12 },
        spread: 0,
        color: Color32::from_black_alpha(if dark { 90 } else { 12 }),
    }
}

pub fn soft_shadow() -> Shadow {
    shadow(is_dark())
}

pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(surface())
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .stroke(Stroke::new(1.0, divider()))
        .shadow(soft_shadow())
        .inner_margin(egui::Margin::symmetric(16, 14))
}

pub fn soft_card() -> egui::Frame {
    egui::Frame::new()
        .fill(primary_tint())
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(egui::Margin::symmetric(16, 14))
}

/// Brand surface used for Home, login and balance summaries.
pub fn hero_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(primary())
        .corner_radius(CornerRadius::same(RADIUS_HERO))
        .inner_margin(egui::Margin::symmetric(16, 14))
}

pub fn button(ui: &mut egui::Ui, label: impl Into<egui::WidgetText>, primary: bool) -> bool {
    action_button(ui, label.into(), primary, Vec2::new(TOUCH * 1.9, TOUCH)).clicked()
}

/// Full-width call to action. Uses the current column width so narrow Android
/// viewports never gain horizontal scrolling from a button.
pub fn cta(ui: &mut egui::Ui, label: impl Into<egui::WidgetText>, primary: bool) -> bool {
    let width = ui.available_width().max(1.0);
    action_button(ui, label.into(), primary, Vec2::new(width, TOUCH + 2.0)).clicked()
}

fn action_button(
    ui: &mut egui::Ui,
    label: egui::WidgetText,
    primary: bool,
    size: Vec2,
) -> egui::Response {
    let palette = palette();
    let (fill, pressed, text, pressed_text, border) = if primary {
        (
            palette.primary,
            palette.primary_pressed,
            palette.primary_action_text(false),
            palette.primary_action_text(true),
            palette.primary,
        )
    } else {
        let text = palette.secondary_action_text();
        (
            palette.secondary,
            palette.secondary,
            text,
            text,
            palette.divider,
        )
    };
    ui.scope(|ui| {
        // egui's active visuals also cover focus and the release click.
        let held = ui
            .ctx()
            .read_response(ui.next_auto_id())
            .is_some_and(|response| response.is_pointer_button_down_on());
        let visuals = ui.visuals_mut();
        visuals.override_text_color = None;
        let style =
            |base: egui::style::WidgetVisuals, fill, text, border| egui::style::WidgetVisuals {
                bg_fill: fill,
                weak_bg_fill: fill,
                bg_stroke: Stroke::new(1.0, border),
                fg_stroke: Stroke::new(1.0, text),
                ..base
            };
        let widgets = &mut visuals.widgets;
        widgets.inactive = style(widgets.inactive, fill, text, border);
        widgets.hovered = style(widgets.hovered, fill, text, text);
        widgets.active = if held {
            style(widgets.active, pressed, pressed_text, pressed_text)
        } else {
            style(widgets.active, fill, text, text)
        };
        ui.add(
            egui::Button::new(label)
                .min_size(size)
                .frame(true)
                .truncate(),
        )
    })
    .inner
}

/// Quiet action for card-level navigation and secondary workflows.
pub fn ghost(ui: &mut egui::Ui, label: impl Into<egui::WidgetText>) -> bool {
    let label: egui::WidgetText = label.into();
    ui.add(
        egui::Button::new(label.color(primary_text()))
            .min_size(Vec2::new(TOUCH, TOUCH))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, primary_tint_deep()))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .truncate(),
    )
    .clicked()
}

pub fn small_button(ui: &mut egui::Ui, label: impl Into<egui::WidgetText>) -> bool {
    let label: egui::WidgetText = label.into();
    ui.add(
        egui::Button::new(label.color(primary_text()))
            .min_size(Vec2::new(TOUCH, TOUCH))
            .fill(primary_tint())
            .stroke(Stroke::new(0.0, Color32::TRANSPARENT))
            .corner_radius(CornerRadius::same(RADIUS_CONTROL))
            .truncate(),
    )
    .clicked()
}

pub fn muted_text(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.colored_label(muted(), text.into());
}

pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(SPACE_MD);
    ui.add(
        egui::Label::new(
            egui::RichText::new(title.to_uppercase())
                .font(font_semi(12.0))
                .color(muted()),
        )
        .truncate(),
    );
    ui.add_space(SPACE_SM);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn palette_switches_between_light_and_dark() {
        let ctx = egui::Context::default();
        apply(&ctx, ThemePreference::Light, None);
        let light = palette();
        assert!(!is_dark());
        assert_eq!(light.background, Palette::LIGHT.background);

        apply(&ctx, ThemePreference::Dark, None);
        let dark = palette();
        assert!(is_dark());
        assert_eq!(dark.background, Palette::DARK.background);
        assert_ne!(light.background, dark.background);
        assert_ne!(light.surface, dark.surface);
        assert_ne!(light.text, dark.text);
        assert_ne!(light.muted, dark.muted);
        assert_ne!(light.primary_text, dark.primary_text);
        assert_eq!(light.accent, dark.accent, "accent is a fixed brand token");
    }

    #[test]
    fn system_theme_prefers_the_platform_signal_and_falls_back_to_light() {
        assert_eq!(resolve_system_theme(None, Some(true)), Theme::Dark);
        assert_eq!(
            resolve_system_theme(Some(Theme::Light), Some(true)),
            Theme::Dark,
            "the platform configuration is authoritative over egui's stale report"
        );
        assert_eq!(
            resolve_system_theme(Some(Theme::Dark), Some(false)),
            Theme::Light
        );
        assert_eq!(resolve_system_theme(Some(Theme::Dark), None), Theme::Dark);
        assert_eq!(resolve_system_theme(None, None), Theme::Light);
    }

    #[test]
    fn effective_theme_follows_system_only_for_the_system_choice() {
        let ctx = egui::Context::default();
        assert_eq!(
            effective_theme(&ctx, ThemePreference::System, None),
            Theme::Light,
            "no OS theme reported falls back to light"
        );

        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(430.0, 900.0),
            )),
            system_theme: Some(Theme::Dark),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |_| {});
        output.textures_delta.clear();
        assert_eq!(
            ctx.system_theme(),
            Some(Theme::Dark),
            "the OS theme must be visible to the resolver"
        );
        assert_eq!(
            effective_theme(&ctx, ThemePreference::System, None),
            Theme::Dark
        );
        assert_eq!(
            effective_theme(&ctx, ThemePreference::Light, Some(true)),
            Theme::Light,
            "an explicit choice ignores the OS theme and platform hint"
        );
        assert_eq!(
            effective_theme(&ctx, ThemePreference::Dark, None),
            Theme::Dark
        );
        assert_eq!(
            effective_theme(&ctx, ThemePreference::System, Some(false)),
            Theme::Light,
            "the platform hint overrides egui's report"
        );
    }

    #[test]
    fn dark_surfaces_keep_readable_text_and_primary_contrast() {
        let dark = Palette::DARK;
        assert!(
            contrast(dark.text, dark.surface) >= 7.0,
            "body text on dark cards: {}",
            contrast(dark.text, dark.surface)
        );
        assert!(
            contrast(dark.text_strong, dark.surface) >= 7.0,
            "strong text on dark cards"
        );
        assert!(
            contrast(dark.muted, dark.surface) >= 4.5,
            "muted text on dark cards"
        );
        assert!(
            contrast(dark.on_primary, dark.primary) >= 4.5,
            "primary button label"
        );
        assert!(
            contrast(dark.primary_text, dark.surface) >= 4.5,
            "accent text on dark cards"
        );
        assert!(
            contrast(dark.primary_text, dark.primary_tint) >= 4.5,
            "accent text on dark tint"
        );
        assert!(
            contrast(dark.accent_text, dark.accent) >= 4.5,
            "accent chip label"
        );
        assert!(
            contrast(dark.accent, dark.primary_tint_deep) >= 4.5,
            "accent tint label"
        );
        assert!(
            contrast(dark.text, dark.primary_tint) >= 7.0,
            "body text on tint"
        );
    }

    #[test]
    fn text_on_uses_theme_surfaces() {
        let ctx = egui::Context::default();
        apply(&ctx, ThemePreference::Light, None);
        assert_eq!(text_on(primary()), on_primary());
        assert_eq!(text_on(surface()), text());
        assert_eq!(text_on(primary_tint()), text());
        assert_eq!(text_on(accent()), accent_text());

        apply(&ctx, ThemePreference::Dark, None);
        assert_eq!(text_on(primary()), on_primary());
        assert_eq!(text_on(surface()), on_primary());
        assert_eq!(text_on(primary_tint()), on_primary());
        assert_eq!(text_on(accent()), accent_text());
        assert_eq!(accent_on_tint(), accent());
    }

    #[test]
    fn text_on_a_bright_fill_stays_readable_in_both_themes() {
        let ctx = egui::Context::default();
        let bright = Color32::from_rgb(0xa8, 0x8c, 0xff);
        apply(&ctx, ThemePreference::Light, None);
        assert!(contrast_ratio(bright, text_on(bright)) >= 4.5);
        apply(&ctx, ThemePreference::Dark, None);
        assert!(contrast_ratio(bright, text_on(bright)) >= 4.5);
    }

    #[test]
    fn custom_palette_overrides_reach_tokens_and_both_themes() {
        let ctx = egui::Context::default();
        let light_primary = Color32::from_rgb(0xff, 0x55, 0x00);
        let dark_primary = Color32::from_rgb(0x80, 0xff, 0xaa);
        let custom = CustomPalette {
            light: PaletteOverrides {
                primary: Some(light_primary),
                ..Default::default()
            },
            dark: PaletteOverrides {
                primary: Some(dark_primary),
                ..Default::default()
            },
        };

        apply_custom(&ctx, ThemePreference::Light, None, custom);
        assert_eq!(primary(), light_primary);
        assert_eq!(palette().background, Palette::LIGHT.background);

        apply_custom(&ctx, ThemePreference::Dark, None, custom);
        assert_eq!(primary(), dark_primary);
        assert_eq!(palette().surface, Palette::DARK.surface);
    }

    #[test]
    fn action_buttons_paint_secondary_and_only_use_pressed_fill_while_held() {
        let ctx = egui::Context::default();
        let pressed = Color32::from_rgb(0x42, 0x42, 0x22);
        let secondary = Color32::from_rgb(0xb8, 0xb9, 0xf4);
        apply_custom(
            &ctx,
            ThemePreference::Light,
            None,
            CustomPalette {
                light: PaletteOverrides {
                    primary_pressed: Some(pressed),
                    secondary: Some(secondary),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let frame = |events| {
            let mut position = egui::Pos2::ZERO;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(300.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response =
                        action_button(ui, "Primary".into(), true, Vec2::new(110.0, TOUCH));
                    position = response.rect.center();
                    if response.clicked() {
                        response.request_focus();
                    }
                    cta(ui, "Secondary", false);
                },
            );
            output.textures_delta.clear();
            let fills: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect) => Some(rect.fill),
                    _ => None,
                })
                .collect();
            (position, fills)
        };
        let (pos, fills) = frame(vec![]);
        assert!(fills.contains(&primary()));
        assert!(fills.contains(&secondary));
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos)]);
        assert!(frame(vec![pointer(true)]).1.contains(&pressed));
        assert!(!frame(vec![pointer(false)]).1.contains(&pressed));
        assert!(!frame(vec![]).1.contains(&pressed));
    }

    #[test]
    fn palette_version_changes_only_for_a_new_palette() {
        let ctx = egui::Context::default();
        apply(&ctx, ThemePreference::Light, None);
        let start = palette_version();
        apply(&ctx, ThemePreference::Light, None);
        assert_eq!(palette_version(), start, "a repeat apply is not a change");

        let custom = CustomPalette {
            light: PaletteOverrides {
                primary: Some(Color32::from_rgb(1, 2, 3)),
                ..Default::default()
            },
            ..Default::default()
        };
        apply_custom(&ctx, ThemePreference::Light, None, custom);
        let changed = palette_version();
        assert!(changed > start, "a custom palette bumps the version");

        apply_custom(&ctx, ThemePreference::Light, None, custom);
        assert_eq!(
            palette_version(),
            changed,
            "reapplying the same custom palette is not a change"
        );
    }

    #[test]
    #[allow(deprecated)]
    fn compatibility_aliases_match_the_semantic_roles() {
        let ctx = egui::Context::default();
        apply(&ctx, ThemePreference::Dark, None);
        assert_eq!(purple(), primary());
        assert_eq!(purple_light(), primary_soft());
        assert_eq!(purple_deep(), primary_deep());
        assert_eq!(purple_dark(), primary_text());
        assert_eq!(tint(), primary_tint());
        assert_eq!(tint_deep(), primary_tint_deep());
        assert_eq!(card_color(), surface());
        assert_eq!(gold(), accent());
        assert_eq!(gold_dark(), accent_text());
        assert_eq!(gold_on_tint(), accent_on_tint());
    }

    #[test]
    fn emphasis_fonts_use_the_bundled_plus_jakarta_families() {
        assert_eq!(
            font_medium(18.0).family,
            FontFamily::Name(FAMILY_MEDIUM.into())
        );
        assert_eq!(font_semi(18.0).family, FontFamily::Name(FAMILY_SEMI.into()));
        assert_eq!(font_bold(18.0).family, FontFamily::Name(FAMILY_BOLD.into()));
        assert_eq!(font_body(18.0).family, FontFamily::Proportional);
    }
}
