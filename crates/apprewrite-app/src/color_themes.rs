//! Named color themes offered in Settings. Each theme layers a light and a
//! dark 17-role palette over the built-in theme, so switching themes changes
//! every surface without rebuilding the UI.
//!
//! The palette sheet's roles are mapped onto `apprewrite_theme` roles here;
//! derived tints are computed so custom themes keep readable accents.

use std::sync::OnceLock;

use apprewrite_theme::{CustomPalette, PaletteOverrides};
use egui::Color32;

/// One role set from the palette sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaletteSource {
    pub primary: Color32,
    pub primary_pressed: Color32,
    pub on_primary: Color32,
    pub secondary: Color32,
    pub on_secondary: Color32,
    pub accent: Color32,
    pub background: Color32,
    pub surface: Color32,
    pub surface_raised: Color32,
    pub border: Color32,
    pub text_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub success: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub info: Color32,
}

/// A selectable theme. `Classic` has no overrides and keeps the built-in
/// palette; every other theme supplies both light and dark role sets.
#[derive(Clone, Copy, Debug)]
pub struct ThemePalette {
    pub id: &'static str,
    pub name: &'static str,
    pub light: Option<PaletteSource>,
    pub dark: Option<PaletteSource>,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
    )
}

const fn seed_mix(from: Color32, to: Color32, percent: u16) -> Color32 {
    const fn channel(a: u8, b: u8, percent: u16) -> u8 {
        ((a as u16 * (100 - percent) + b as u16 * percent + 50) / 100) as u8
    }
    Color32::from_rgb(
        channel(from.r(), to.r(), percent),
        channel(from.g(), to.g(), percent),
        channel(from.b(), to.b(), percent),
    )
}

// The export supplies five roles in one mode. Preserve them there and use
// the same hue family to build the opposite mode and the supporting roles.
const fn imported(
    id: &'static str,
    name: &'static str,
    dark_first: bool,
    seed: [u32; 5],
) -> ThemePalette {
    let [primary, secondary, accent, background, surface] = seed;
    let primary = rgb(primary);
    let secondary = rgb(secondary);
    let accent = rgb(accent);
    let light_primary = if dark_first {
        seed_mix(primary, Color32::BLACK, 22)
    } else {
        primary
    };
    let dark_primary = if dark_first {
        primary
    } else {
        seed_mix(primary, Color32::WHITE, 38)
    };
    let light_background = if dark_first {
        seed_mix(rgb(0xFAFAFC), primary, 5)
    } else {
        rgb(background)
    };
    let dark_background = if dark_first {
        rgb(background)
    } else {
        seed_mix(rgb(0x12131A), primary, 8)
    };
    let light_surface = if dark_first {
        Color32::WHITE
    } else {
        rgb(surface)
    };
    let dark_surface = if dark_first {
        rgb(surface)
    } else {
        seed_mix(rgb(0x1C1D25), primary, 10)
    };
    ThemePalette {
        id,
        name,
        light: Some(PaletteSource {
            primary: light_primary,
            primary_pressed: seed_mix(light_primary, Color32::BLACK, 22),
            on_primary: Color32::WHITE,
            secondary,
            on_secondary: Color32::BLACK,
            accent,
            background: light_background,
            surface: light_surface,
            surface_raised: seed_mix(light_surface, light_primary, 7),
            border: seed_mix(light_background, light_primary, 23),
            text_strong: rgb(0x1B202C),
            text: rgb(0x252A37),
            text_muted: rgb(0x4C5363),
            success: rgb(0x17623F),
            danger: rgb(0x922A44),
            warning: rgb(0x734708),
            info: rgb(0x254F88),
        }),
        dark: Some(PaletteSource {
            primary: dark_primary,
            primary_pressed: seed_mix(dark_primary, Color32::WHITE, 18),
            on_primary: Color32::BLACK,
            secondary,
            on_secondary: Color32::BLACK,
            accent,
            background: dark_background,
            surface: dark_surface,
            surface_raised: seed_mix(dark_surface, dark_primary, 9),
            border: seed_mix(dark_surface, rgb(0xBBC2D1), 29),
            text_strong: rgb(0xF3F5FB),
            text: rgb(0xE3E7F1),
            text_muted: rgb(0xB7C1D2),
            success: rgb(0x83D6A8),
            danger: rgb(0xFF9DAF),
            warning: rgb(0xF4C67E),
            info: rgb(0x92C5FF),
        }),
    }
}

/// Themes in picker order. Classic stays first so the default is obvious.
const BASE_THEMES: &[ThemePalette] = &[
    ThemePalette {
        id: "classic",
        name: "Classic",
        light: None,
        dark: None,
    },
    ThemePalette {
        id: "royal_regalia",
        name: "Royal Regalia",
        light: Some(PaletteSource {
            primary: rgb(0x6B1D8A),
            primary_pressed: rgb(0x551670),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0x3F3D9E),
            on_secondary: rgb(0xFFFFFF),
            accent: rgb(0xB0307A),
            background: rgb(0xF8F6FC),
            surface: rgb(0xFFFFFF),
            surface_raised: rgb(0xF1EDF8),
            border: rgb(0xDCD4EA),
            text_strong: rgb(0x1A1030),
            text: rgb(0x2E2442),
            text_muted: rgb(0x5F5672),
            success: rgb(0x1E7A3C),
            danger: rgb(0xB3261E),
            warning: rgb(0xA15C00),
            info: rgb(0x3A55C4),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xD08EF0),
            primary_pressed: rgb(0xB672E0),
            on_primary: rgb(0x1F0A33),
            secondary: rgb(0x9FA3F5),
            on_secondary: rgb(0x12143A),
            accent: rgb(0xF08AC4),
            background: rgb(0x0D0A14),
            surface: rgb(0x17121F),
            surface_raised: rgb(0x221B2D),
            border: rgb(0x3A3048),
            text_strong: rgb(0xF5F0FC),
            text: rgb(0xE2DAEE),
            text_muted: rgb(0xA99DBB),
            success: rgb(0x5CCB7E),
            danger: rgb(0xFF7A72),
            warning: rgb(0xF5A84A),
            info: rgb(0x8FA8FF),
        }),
    },
    ThemePalette {
        id: "cobalt",
        name: "Cobalt",
        light: Some(PaletteSource {
            primary: rgb(0x1C3FAA),
            primary_pressed: rgb(0x142F82),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0x3F5FD0),
            on_secondary: rgb(0xFFFFFF),
            accent: rgb(0x2A4FCB),
            background: rgb(0xF5F7FE),
            surface: rgb(0xFFFFFF),
            surface_raised: rgb(0xF9FAFF),
            border: rgb(0xA6B2D6),
            text_strong: rgb(0x0B1333),
            text: rgb(0x151F44),
            text_muted: rgb(0x475273),
            success: rgb(0x17723A),
            danger: rgb(0xB3261E),
            warning: rgb(0x8F5200),
            info: rgb(0x1F55C4),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0x8FA8FF),
            primary_pressed: rgb(0xAEBFFF),
            on_primary: rgb(0x0A1440),
            secondary: rgb(0x2B3E8A),
            on_secondary: rgb(0xE3E9FF),
            accent: rgb(0xA9B9FF),
            background: rgb(0x06070E),
            surface: rgb(0x0E1120),
            surface_raised: rgb(0x181C33),
            border: rgb(0x3C4570),
            text_strong: rgb(0xF5F6FF),
            text: rgb(0xDFE3F7),
            text_muted: rgb(0xA8AFCF),
            success: rgb(0x62D48E),
            danger: rgb(0xFF8A80),
            warning: rgb(0xF4B651),
            info: rgb(0x8DB8FF),
        }),
    },
    ThemePalette {
        id: "azure_sky",
        name: "Azure Sky",
        light: Some(PaletteSource {
            primary: rgb(0x0852A0),
            primary_pressed: rgb(0x063F7C),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xD6E8FB),
            on_secondary: rgb(0x0A3768),
            accent: rgb(0x1565C8),
            background: rgb(0xF4F8FD),
            surface: rgb(0xFFFFFF),
            surface_raised: rgb(0xF8FBFF),
            border: rgb(0xA3B8D0),
            text_strong: rgb(0x08172B),
            text: rgb(0x14263C),
            text_muted: rgb(0x44576E),
            success: rgb(0x17723A),
            danger: rgb(0xB3261E),
            warning: rgb(0x8F5200),
            info: rgb(0x0A5BB0),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0x72B8FF),
            primary_pressed: rgb(0x9ACBFF),
            on_primary: rgb(0x03172D),
            secondary: rgb(0x1D3B5E),
            on_secondary: rgb(0xD9EAFE),
            accent: rgb(0x7FD0FF),
            background: rgb(0x06090F),
            surface: rgb(0x0E1520),
            surface_raised: rgb(0x172232),
            border: rgb(0x3A4D66),
            text_strong: rgb(0xF5F9FE),
            text: rgb(0xDDE7F3),
            text_muted: rgb(0xA5B5C9),
            success: rgb(0x62D48E),
            danger: rgb(0xFF8A80),
            warning: rgb(0xF4B651),
            info: rgb(0x7FC4FF),
        }),
    },
    ThemePalette {
        id: "neon_orchid",
        name: "Neon Orchid",
        light: Some(PaletteSource {
            primary: rgb(0xB0179A),
            primary_pressed: rgb(0x8E127C),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0x8A2BE2),
            on_secondary: rgb(0xFFFFFF),
            accent: rgb(0xD51F83),
            background: rgb(0xFEF7FD),
            surface: rgb(0xFFFFFF),
            surface_raised: rgb(0xF9ECF7),
            border: rgb(0xEDCFE8),
            text_strong: rgb(0x25051F),
            text: rgb(0x3A1534),
            text_muted: rgb(0x6B4A64),
            success: rgb(0x15803D),
            danger: rgb(0xD0213A),
            warning: rgb(0xA35400),
            info: rgb(0x1E5FD9),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xF472E0),
            primary_pressed: rgb(0xE04FCB),
            on_primary: rgb(0x2B0026),
            secondary: rgb(0xB87BFF),
            on_secondary: rgb(0x1A0538),
            accent: rgb(0xFF5FAE),
            background: rgb(0x0D050C),
            surface: rgb(0x1A0D18),
            surface_raised: rgb(0x271425),
            border: rgb(0x3F2339),
            text_strong: rgb(0xFFF0FC),
            text: rgb(0xF0D8EC),
            text_muted: rgb(0xBE9CB7),
            success: rgb(0x4ADE80),
            danger: rgb(0xFF5C73),
            warning: rgb(0xFFC233),
            info: rgb(0x6EA8FF),
        }),
    },
    ThemePalette {
        id: "electric_ink",
        name: "Electric Ink",
        light: Some(PaletteSource {
            primary: rgb(0x5C2EDB),
            primary_pressed: rgb(0x4721B5),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0x8A3FE0),
            on_secondary: rgb(0xFFFFFF),
            accent: rgb(0x3D5BE8),
            background: rgb(0xF8F8FF),
            surface: rgb(0xFFFFFF),
            surface_raised: rgb(0xEFEFFD),
            border: rgb(0xDCDBF5),
            text_strong: rgb(0x120F2E),
            text: rgb(0x2C2950),
            text_muted: rgb(0x5E5C80),
            success: rgb(0x15803D),
            danger: rgb(0xC2283B),
            warning: rgb(0xB45309),
            info: rgb(0x2563EB),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xA88CFF),
            primary_pressed: rgb(0x9070F5),
            on_primary: rgb(0x120A33),
            secondary: rgb(0xC29CFF),
            on_secondary: rgb(0x1E0B3A),
            accent: rgb(0x86A0FF),
            background: rgb(0x07070F),
            surface: rgb(0x11111C),
            surface_raised: rgb(0x1B1A29),
            border: rgb(0x2C2B40),
            text_strong: rgb(0xF2F1FF),
            text: rgb(0xD3D2EE),
            text_muted: rgb(0x9A98B8),
            success: rgb(0x4ADE80),
            danger: rgb(0xF87171),
            warning: rgb(0xFBBF24),
            info: rgb(0x60A5FA),
        }),
    },
    ThemePalette {
        id: "periwinkle_dawn",
        name: "Periwinkle Dawn",
        light: Some(PaletteSource {
            primary: rgb(0x7A4EDC),
            primary_pressed: rgb(0x6338C4),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0x8C4ED0),
            on_secondary: rgb(0xFFFFFF),
            accent: rgb(0x4F6BCC),
            background: rgb(0xFAF9FF),
            surface: rgb(0xFFFFFF),
            surface_raised: rgb(0xF2F0FE),
            border: rgb(0xE0DCF8),
            text_strong: rgb(0x1A1538),
            text: rgb(0x352F5C),
            text_muted: rgb(0x66618A),
            success: rgb(0x16803F),
            danger: rgb(0xC0283E),
            warning: rgb(0xA8510A),
            info: rgb(0x2D62E0),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xBBA3FF),
            primary_pressed: rgb(0xA588F5),
            on_primary: rgb(0x1A1040),
            secondary: rgb(0xCFA8F5),
            on_secondary: rgb(0x241040),
            accent: rgb(0x9DB2FF),
            background: rgb(0x0A0912),
            surface: rgb(0x15131F),
            surface_raised: rgb(0x201D2D),
            border: rgb(0x332F47),
            text_strong: rgb(0xF5F3FF),
            text: rgb(0xDAD6F2),
            text_muted: rgb(0xA29DC4),
            success: rgb(0x58DA88),
            danger: rgb(0xF77F86),
            warning: rgb(0xF7C04A),
            info: rgb(0x6FA9FA),
        }),
    },
    ThemePalette {
        id: "amethyst_ember",
        name: "Amethyst Ember",
        light: Some(PaletteSource {
            primary: rgb(0x9B1FB0),
            primary_pressed: rgb(0x7E1690),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xC02A86),
            on_secondary: rgb(0xFFFFFF),
            accent: rgb(0x7B3FE4),
            background: rgb(0xFDF8FC),
            surface: rgb(0xFFFFFF),
            surface_raised: rgb(0xF8EEF6),
            border: rgb(0xEBD7E6),
            text_strong: rgb(0x2A0F28),
            text: rgb(0x46284A),
            text_muted: rgb(0x765C78),
            success: rgb(0x15803D),
            danger: rgb(0xC2283B),
            warning: rgb(0xB45309),
            info: rgb(0x2563EB),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xE08AEF),
            primary_pressed: rgb(0xCB6BDD),
            on_primary: rgb(0x2A0630),
            secondary: rgb(0xF48BC4),
            on_secondary: rgb(0x33071F),
            accent: rgb(0xA98BFF),
            background: rgb(0x0E070D),
            surface: rgb(0x1A1019),
            surface_raised: rgb(0x261824),
            border: rgb(0x3D2A3A),
            text_strong: rgb(0xFCF1FA),
            text: rgb(0xE8D5E5),
            text_muted: rgb(0xB49AB0),
            success: rgb(0x4ADE80),
            danger: rgb(0xF87171),
            warning: rgb(0xFBBF24),
            info: rgb(0x60A5FA),
        }),
    },
    ThemePalette {
        id: "forest",
        name: "Forest",
        light: Some(PaletteSource {
            primary: rgb(0x226440),
            primary_pressed: rgb(0x174A2E),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xD9E9D7),
            on_secondary: rgb(0x22462C),
            accent: rgb(0x5B7629),
            background: rgb(0xF3F8F0),
            surface: rgb(0xFCFEFA),
            surface_raised: rgb(0xE8F0E5),
            border: rgb(0xCCDCCB),
            text_strong: rgb(0x14271B),
            text: rgb(0x294135),
            text_muted: rgb(0x4D6555),
            success: rgb(0x15623D),
            danger: rgb(0xA42B40),
            warning: rgb(0x80500E),
            info: rgb(0x1C5D83),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0x85CC98),
            primary_pressed: rgb(0xA6DDB4),
            on_primary: rgb(0x10271A),
            secondary: rgb(0x274634),
            on_secondary: rgb(0xDAEFDE),
            accent: rgb(0xB8D87D),
            background: rgb(0x0D1711),
            surface: rgb(0x16241B),
            surface_raised: rgb(0x1F3025),
            border: rgb(0x354B3D),
            text_strong: rgb(0xF1F8EE),
            text: rgb(0xD8E8D9),
            text_muted: rgb(0xA1B8A6),
            success: rgb(0x77D8A3),
            danger: rgb(0xFF9DA3),
            warning: rgb(0xF5C373),
            info: rgb(0x8DCBFF),
        }),
    },
    ThemePalette {
        id: "tidepool",
        name: "Tidepool",
        light: Some(PaletteSource {
            primary: rgb(0x006761),
            primary_pressed: rgb(0x004E49),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xD3ECE6),
            on_secondary: rgb(0x004A43),
            accent: rgb(0x007B6D),
            background: rgb(0xEFF8F6),
            surface: rgb(0xFAFEFD),
            surface_raised: rgb(0xE1F0ED),
            border: rgb(0xBDD9D4),
            text_strong: rgb(0x102C28),
            text: rgb(0x244540),
            text_muted: rgb(0x45655F),
            success: rgb(0x15623D),
            danger: rgb(0xA42B40),
            warning: rgb(0x80500E),
            info: rgb(0x1C5D83),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0x69D4BE),
            primary_pressed: rgb(0x99E4D4),
            on_primary: rgb(0x092B26),
            secondary: rgb(0x204B45),
            on_secondary: rgb(0xD8F3EC),
            accent: rgb(0x90E3CF),
            background: rgb(0x0A1716),
            surface: rgb(0x122524),
            surface_raised: rgb(0x1B3330),
            border: rgb(0x30504C),
            text_strong: rgb(0xEDFAF6),
            text: rgb(0xD2E9E3),
            text_muted: rgb(0x9DBCB5),
            success: rgb(0x77D8A3),
            danger: rgb(0xFF9DA3),
            warning: rgb(0xF5C373),
            info: rgb(0x8DCBFF),
        }),
    },
    ThemePalette {
        id: "copper",
        name: "Copper",
        light: Some(PaletteSource {
            primary: rgb(0x9B401D),
            primary_pressed: rgb(0x793114),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xF6E0D2),
            on_secondary: rgb(0x68341F),
            accent: rgb(0xA64A30),
            background: rgb(0xFCF4EE),
            surface: rgb(0xFFFCF9),
            surface_raised: rgb(0xF6E8DD),
            border: rgb(0xE6CEBE),
            text_strong: rgb(0x39241D),
            text: rgb(0x4F372D),
            text_muted: rgb(0x705449),
            success: rgb(0x15623D),
            danger: rgb(0xA42B40),
            warning: rgb(0x80500E),
            info: rgb(0x1C5D83),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xFFAA81),
            primary_pressed: rgb(0xFFC0A0),
            on_primary: rgb(0x36180B),
            secondary: rgb(0x553326),
            on_secondary: rgb(0xFBE4D5),
            accent: rgb(0xED966E),
            background: rgb(0x1A120F),
            surface: rgb(0x281B16),
            surface_raised: rgb(0x38251D),
            border: rgb(0x56392D),
            text_strong: rgb(0xFFF4EC),
            text: rgb(0xF0DCD0),
            text_muted: rgb(0xC6AB9C),
            success: rgb(0x77D8A3),
            danger: rgb(0xFF9DA3),
            warning: rgb(0xF5C373),
            info: rgb(0x8DCBFF),
        }),
    },
    ThemePalette {
        id: "marigold",
        name: "Marigold",
        light: Some(PaletteSource {
            primary: rgb(0x855900),
            primary_pressed: rgb(0x694500),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xF9E8B7),
            on_secondary: rgb(0x5D4107),
            accent: rgb(0xE4AA25),
            background: rgb(0xFCF8E9),
            surface: rgb(0xFFFDF6),
            surface_raised: rgb(0xF5EDD3),
            border: rgb(0xE1D4AA),
            text_strong: rgb(0x302711),
            text: rgb(0x493C1E),
            text_muted: rgb(0x685A36),
            success: rgb(0x15623D),
            danger: rgb(0xA42B40),
            warning: rgb(0x80500E),
            info: rgb(0x1C5D83),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xF3CC62),
            primary_pressed: rgb(0xFADE8C),
            on_primary: rgb(0x302200),
            secondary: rgb(0x4C3C17),
            on_secondary: rgb(0xF7E8BF),
            accent: rgb(0xE5AE38),
            background: rgb(0x19160E),
            surface: rgb(0x252015),
            surface_raised: rgb(0x332C1B),
            border: rgb(0x534727),
            text_strong: rgb(0xFFF8E5),
            text: rgb(0xEDE2C5),
            text_muted: rgb(0xBEB291),
            success: rgb(0x77D8A3),
            danger: rgb(0xFF9DA3),
            warning: rgb(0xF5C373),
            info: rgb(0x8DCBFF),
        }),
    },
    ThemePalette {
        id: "cranberry",
        name: "Cranberry",
        light: Some(PaletteSource {
            primary: rgb(0x942842),
            primary_pressed: rgb(0x731C30),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xF6DCE3),
            on_secondary: rgb(0x642037),
            accent: rgb(0xA43B58),
            background: rgb(0xFCF2F4),
            surface: rgb(0xFFFBFC),
            surface_raised: rgb(0xF6E6EA),
            border: rgb(0xE7CBD3),
            text_strong: rgb(0x361B24),
            text: rgb(0x51313D),
            text_muted: rgb(0x72505D),
            success: rgb(0x15623D),
            danger: rgb(0xA42B40),
            warning: rgb(0x80500E),
            info: rgb(0x1C5D83),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xF794AD),
            primary_pressed: rgb(0xFFB3C6),
            on_primary: rgb(0x390F20),
            secondary: rgb(0x502A38),
            on_secondary: rgb(0xF9DEE7),
            accent: rgb(0xF7ADC0),
            background: rgb(0x1A1015),
            surface: rgb(0x281920),
            surface_raised: rgb(0x37242D),
            border: rgb(0x553641),
            text_strong: rgb(0xFFF1F5),
            text: rgb(0xEFD9E1),
            text_muted: rgb(0xC4A6B2),
            success: rgb(0x77D8A3),
            danger: rgb(0xFF9DA3),
            warning: rgb(0xF5C373),
            info: rgb(0x8DCBFF),
        }),
    },
    ThemePalette {
        id: "graphite",
        name: "Graphite",
        light: Some(PaletteSource {
            primary: rgb(0x373A3F),
            primary_pressed: rgb(0x26292D),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xE2E4E6),
            on_secondary: rgb(0x303338),
            accent: rgb(0x555A62),
            background: rgb(0xF3F4F5),
            surface: rgb(0xFCFCFD),
            surface_raised: rgb(0xEAEBEE),
            border: rgb(0xD1D3D7),
            text_strong: rgb(0x17191C),
            text: rgb(0x34383D),
            text_muted: rgb(0x555B62),
            success: rgb(0x15623D),
            danger: rgb(0xA42B40),
            warning: rgb(0x80500E),
            info: rgb(0x1C5D83),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xCCD0D5),
            primary_pressed: rgb(0xE0E3E7),
            on_primary: rgb(0x1C1F22),
            secondary: rgb(0x3A3D42),
            on_secondary: rgb(0xF0F1F3),
            accent: rgb(0xB2BAC5),
            background: rgb(0x141517),
            surface: rgb(0x202124),
            surface_raised: rgb(0x2B2D30),
            border: rgb(0x44474C),
            text_strong: rgb(0xF5F6F7),
            text: rgb(0xE0E2E5),
            text_muted: rgb(0xADB1B7),
            success: rgb(0x77D8A3),
            danger: rgb(0xFF9DA3),
            warning: rgb(0xF5C373),
            info: rgb(0x8DCBFF),
        }),
    },
    ThemePalette {
        id: "olive_mist",
        name: "Olive Mist",
        light: Some(PaletteSource {
            primary: rgb(0x595933),
            primary_pressed: rgb(0x424222),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xB8B9F4),
            on_secondary: rgb(0x303038),
            accent: rgb(0x90905D),
            background: rgb(0xEBECE2),
            surface: rgb(0xFAFAF4),
            surface_raised: rgb(0xE0E1D6),
            border: rgb(0xC9C9CB),
            text_strong: rgb(0x26262D),
            text: rgb(0x303038),
            text_muted: rgb(0x56565A),
            success: rgb(0x15623D),
            danger: rgb(0x912338),
            warning: rgb(0x75480A),
            info: rgb(0x344F85),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0xB8B9F4),
            primary_pressed: rgb(0xCECEF9),
            on_primary: rgb(0x303038),
            secondary: rgb(0x90905D),
            on_secondary: rgb(0x1C1C14),
            accent: rgb(0xD7D79B),
            background: rgb(0x24242B),
            surface: rgb(0x303038),
            surface_raised: rgb(0x393941),
            border: rgb(0x50505A),
            text_strong: rgb(0xF5F5EE),
            text: rgb(0xEBECE2),
            text_muted: rgb(0xC9C9CB),
            success: rgb(0x8ADBAB),
            danger: rgb(0xFF9DA3),
            warning: rgb(0xF5C373),
            info: rgb(0xA5CEFF),
        }),
    },
    ThemePalette {
        id: "rose_tide",
        name: "Rose Tide",
        light: Some(PaletteSource {
            primary: rgb(0x413C58),
            primary_pressed: rgb(0x2E2943),
            on_primary: rgb(0xFFFFFF),
            secondary: rgb(0xC2EABD),
            on_secondary: rgb(0x253C29),
            accent: rgb(0x08B2E3),
            background: rgb(0xFBF6F6),
            surface: rgb(0xFFFCFC),
            surface_raised: rgb(0xF0D2D1),
            border: rgb(0x8F754F),
            text_strong: rgb(0x272338),
            text: rgb(0x413C58),
            text_muted: rgb(0x594E62),
            success: rgb(0x205B3E),
            danger: rgb(0x842B49),
            warning: rgb(0x69440D),
            info: rgb(0x184F6A),
        }),
        dark: Some(PaletteSource {
            primary: rgb(0x38C8EF),
            primary_pressed: rgb(0x61CDEA),
            on_primary: rgb(0x132430),
            secondary: rgb(0xF0D2D1),
            on_secondary: rgb(0x413C58),
            accent: rgb(0xC2EABD),
            background: rgb(0x252235),
            surface: rgb(0x413C58),
            surface_raised: rgb(0x47425D),
            border: rgb(0x8F754F),
            text_strong: rgb(0xFFF3F3),
            text: rgb(0xF0D2D1),
            text_muted: rgb(0xDDD2E6),
            success: rgb(0xC2EABD),
            danger: rgb(0xFFB6C9),
            warning: rgb(0xF4D3A0),
            info: rgb(0x92DBF2),
        }),
    },
];

const IMPORTED_THEMES: &[ThemePalette] = &[
    imported(
        "midnight_blue",
        "Midnight Blue",
        false,
        [0x2563EB, 0x1E40AF, 0x38BDF8, 0xF8FAFC, 0xFFFFFF],
    ),
    imported(
        "ocean_breeze",
        "Ocean Breeze",
        false,
        [0x0F766E, 0x14B8A6, 0x5EEAD4, 0xF0FDFA, 0xFFFFFF],
    ),
    imported(
        "lavender_dream",
        "Lavender Dream",
        false,
        [0x7C3AED, 0xA78BFA, 0xF0ABFC, 0xFAF5FF, 0xFFFFFF],
    ),
    imported(
        "sunset_glow",
        "Sunset Glow",
        false,
        [0xEA580C, 0xF97316, 0xFBBF24, 0xFFF7ED, 0xFFFFFF],
    ),
    imported(
        "forest_green",
        "Forest Green",
        false,
        [0x166534, 0x22C55E, 0xA3E635, 0xF0FDF4, 0xFFFFFF],
    ),
    imported(
        "rose_quartz",
        "Rose Quartz",
        false,
        [0xBE185D, 0xEC4899, 0xFDA4AF, 0xFFF1F2, 0xFFFFFF],
    ),
    imported(
        "cyberpunk",
        "Cyberpunk",
        true,
        [0x7C3AED, 0x06B6D4, 0xE879F9, 0x09090B, 0x18181B],
    ),
    imported(
        "slate_minimal",
        "Slate Minimal",
        false,
        [0x334155, 0x64748B, 0x0EA5E9, 0xF1F5F9, 0xFFFFFF],
    ),
    imported(
        "royal_purple",
        "Royal Purple",
        false,
        [0x581C87, 0x9333EA, 0xD8B4FE, 0xFAF5FF, 0xFFFFFF],
    ),
    imported(
        "coral_pop",
        "Coral Pop",
        false,
        [0xE11D48, 0xFB7185, 0xFDBA74, 0xFFF7ED, 0xFFFFFF],
    ),
    imported(
        "nordic_frost",
        "Nordic Frost",
        false,
        [0x475569, 0x94A3B8, 0x7DD3FC, 0xF0F9FF, 0xFFFFFF],
    ),
    imported(
        "emerald_finance",
        "Emerald Finance",
        false,
        [0x047857, 0x10B981, 0x34D399, 0xECFDF5, 0xFFFFFF],
    ),
    imported(
        "dark_obsidian",
        "Dark Obsidian",
        true,
        [0x6366F1, 0x818CF8, 0x22D3EE, 0x09090B, 0x18181B],
    ),
    imported(
        "peach_cream",
        "Peach Cream",
        false,
        [0xC2410C, 0xFB923C, 0xFDBA74, 0xFFF7ED, 0xFFFBEB],
    ),
    imported(
        "sakura",
        "Sakura",
        false,
        [0xDB2777, 0xF472B6, 0xFDA4AF, 0xFFF1F2, 0xFFFFFF],
    ),
    imported(
        "arctic_blue",
        "Arctic Blue",
        false,
        [0x0369A1, 0x0EA5E9, 0x7DD3FC, 0xF0F9FF, 0xFFFFFF],
    ),
    imported(
        "vintage_earth",
        "Vintage Earth",
        false,
        [0x78350F, 0xA16207, 0xD6A76C, 0xF5F0E8, 0xFFFCF5],
    ),
    imported(
        "neon_matrix",
        "Neon Matrix",
        true,
        [0x16A34A, 0x4ADE80, 0xA3E635, 0x090F0A, 0x151F16],
    ),
    imported(
        "cobalt_gold",
        "Cobalt & Gold",
        false,
        [0x1E3A8A, 0x2563EB, 0xD4A72C, 0xF8FAFC, 0xFFFFFF],
    ),
    imported(
        "midnight_rose",
        "Midnight Rose",
        true,
        [0x9D174D, 0xE11D48, 0xFB7185, 0x18111B, 0x241923],
    ),
];

pub const DEFAULT_THEME: &str = "classic";

mod systems;

pub const THEMES: &[ThemePalette] = &all_themes();

const PROVIDED_COUNT: usize = BASE_THEMES.len() + IMPORTED_THEMES.len();

const fn all_themes() -> [ThemePalette; PROVIDED_COUNT + systems::THEMES.len()] {
    let mut themes = [BASE_THEMES[0]; PROVIDED_COUNT + systems::THEMES.len()];
    let mut index = 0;
    while index < BASE_THEMES.len() {
        themes[index] = BASE_THEMES[index];
        index += 1;
    }
    while index < PROVIDED_COUNT {
        themes[index] = IMPORTED_THEMES[index - BASE_THEMES.len()];
        index += 1;
    }
    while index < themes.len() {
        themes[index] = systems::THEMES[index - PROVIDED_COUNT].0;
        index += 1;
    }
    themes
}

pub fn find(id: &str) -> Option<&'static ThemePalette> {
    THEMES.iter().find(|theme| theme.id == id)
}

pub fn display_name(id: &str) -> &'static str {
    find(id).map_or("Classic", |theme| theme.name)
}

/// Resolve the stored id to a custom palette. Unknown ids and `classic`
/// return the empty overrides, which is the built-in palette.
pub fn palette(id: &str) -> CustomPalette {
    static PALETTES: [OnceLock<CustomPalette>; THEMES.len()] =
        [const { OnceLock::new() }; THEMES.len()];
    let Some(index) = THEMES.iter().position(|theme| theme.id == id) else {
        return CustomPalette::default();
    };
    let theme = THEMES[index];
    let (Some(light), Some(dark)) = (theme.light, theme.dark) else {
        return CustomPalette::default();
    };
    *PALETTES[index].get_or_init(|| {
        let mut result = CustomPalette {
            light: overrides(&light, false),
            dark: overrides(&dark, true),
        };
        if index >= BASE_THEMES.len() {
            let accent = index
                .checked_sub(PROVIDED_COUNT)
                .map(|i| systems::THEMES[i].1);
            refine_imported(&mut result.light, &light, false, accent.map(|pair| pair[0]));
            refine_imported(&mut result.dark, &dark, true, accent.map(|pair| pair[1]));
        }
        result
    })
}

fn overrides(src: &PaletteSource, dark: bool) -> PaletteOverrides {
    PaletteOverrides {
        primary: Some(src.primary),
        primary_pressed: Some(src.primary_pressed),
        secondary: Some(src.secondary),
        on_secondary: Some(src.on_secondary),
        // A light tint of the brand colour, for copy on the deep brand
        // surfaces below. Deriving it from white (not `on_primary`) keeps it
        // light even when a bright dark-mode primary has dark label text.
        primary_soft: Some(mix(src.primary, Color32::WHITE, 0.88)),
        // Deep brand surface for the Home hero, eCard and balance. A bright
        // dark-mode primary is darkened until white copy clears 4.5:1.
        primary_deep: Some(if dark {
            deepen(src.primary)
        } else {
            src.primary_pressed
        }),
        primary_text: Some(if dark {
            src.primary
        } else {
            src.primary_pressed
        }),
        primary_tint: Some(mix(src.primary, src.background, 0.90)),
        primary_tint_deep: Some(mix(src.primary, src.background, 0.80)),
        background: Some(src.background),
        surface: Some(src.surface),
        surface_alt: Some(src.surface_raised),
        text: Some(src.text),
        text_strong: Some(src.text_strong),
        muted: Some(src.text_muted),
        divider: Some(src.border),
        accent: Some(src.accent),
        accent_text: Some(best_on(src.accent)),
        success: Some(src.success),
        warning: Some(src.warning),
        danger: Some(src.danger),
        info: Some(src.info),
        on_primary: Some(src.on_primary),
    }
}

fn refine_imported(
    roles: &mut PaletteOverrides,
    src: &PaletteSource,
    dark: bool,
    accent_ink: Option<Color32>,
) {
    let surfaces = [src.background, src.surface, src.surface_raised];
    let brand_text = if dark {
        src.primary
    } else {
        src.primary_pressed
    };
    let tint = mix(src.primary, src.background, 0.90);
    let tint_deep = mix(src.primary, src.background, 0.80);
    if !dark && contrast(src.primary_pressed, mix(src.primary, Color32::WHITE, 0.88)) < 4.5 {
        roles.primary_deep = Some(deepen(src.primary));
    }
    roles.primary_text = Some(legible(
        brand_text,
        [
            src.background,
            src.surface,
            src.surface_raised,
            tint,
            tint_deep,
        ],
        dark,
    ));
    roles.on_primary = Some(on_fill(src.primary, src.on_primary));
    roles.on_secondary = Some(on_fill(src.secondary, src.on_secondary));
    if let Some(ink) = accent_ink {
        roles.accent_text = Some(on_fill(src.accent, ink));
    }
    roles.text = Some(legible(src.text, surfaces, dark));
    roles.text_strong = Some(legible(src.text_strong, surfaces, dark));
    roles.muted = Some(legible(src.text_muted, surfaces, dark));
    roles.success = Some(legible(src.success, surfaces, dark));
    roles.warning = Some(legible(src.warning, surfaces, dark));
    roles.danger = Some(legible(src.danger, surfaces, dark));
    roles.info = Some(legible(src.info, surfaces, dark));
}

fn on_fill(fill: Color32, preferred: Color32) -> Color32 {
    if contrast(fill, preferred) >= 4.5 {
        preferred
    } else {
        best_on(fill)
    }
}

fn legible<const N: usize>(color: Color32, surfaces: [Color32; N], dark: bool) -> Color32 {
    let endpoint = if dark { Color32::WHITE } else { Color32::BLACK };
    (0..=20)
        .map(|step| mix(color, endpoint, step as f32 / 20.0))
        .find(|ink| {
            surfaces
                .iter()
                .all(|&surface| contrast(*ink, surface) >= 4.5)
        })
        .unwrap_or(endpoint)
}

/// Darken `fill` just enough that white copy clears 4.5:1. Scaling the RGB
/// channels keeps the hue; stops early once the ratio is met.
fn deepen(fill: Color32) -> Color32 {
    if contrast(fill, Color32::WHITE) >= 5.5 {
        return fill;
    }
    let mut scale = 0.95_f32;
    loop {
        let channel = |value: u8| (f32::from(value) * scale).round() as u8;
        let deep = Color32::from_rgb(channel(fill.r()), channel(fill.g()), channel(fill.b()));
        if contrast(deep, Color32::WHITE) >= 5.5 || scale <= 0.30 {
            return deep;
        }
        scale -= 0.05;
    }
}

/// Linear RGB mix. `t` is the share of `to`.
fn mix(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let channel = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
    )
}

fn best_on(fill: Color32) -> Color32 {
    if contrast(fill, Color32::WHITE) >= contrast(fill, Color32::BLACK) {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

fn contrast(a: Color32, b: Color32) -> f32 {
    fn channel(value: u8) -> f32 {
        let value = f32::from(value) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }
    let lum =
        |c: Color32| 0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b());
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_lists_the_existing_and_new_themes() {
        let names: Vec<&str> = BASE_THEMES.iter().map(|theme| theme.name).collect();
        assert_eq!(
            names,
            vec![
                "Classic",
                "Royal Regalia",
                "Cobalt",
                "Azure Sky",
                "Neon Orchid",
                "Electric Ink",
                "Periwinkle Dawn",
                "Amethyst Ember",
                "Forest",
                "Tidepool",
                "Copper",
                "Marigold",
                "Cranberry",
                "Graphite",
                "Olive Mist",
                "Rose Tide",
            ]
        );
        assert_eq!(
            IMPORTED_THEMES
                .iter()
                .map(|theme| theme.name)
                .collect::<Vec<_>>(),
            vec![
                "Midnight Blue",
                "Ocean Breeze",
                "Lavender Dream",
                "Sunset Glow",
                "Forest Green",
                "Rose Quartz",
                "Cyberpunk",
                "Slate Minimal",
                "Royal Purple",
                "Coral Pop",
                "Nordic Frost",
                "Emerald Finance",
                "Dark Obsidian",
                "Peach Cream",
                "Sakura",
                "Arctic Blue",
                "Vintage Earth",
                "Neon Matrix",
                "Cobalt & Gold",
                "Midnight Rose",
            ]
        );
    }

    #[test]
    fn configured_action_roles_reach_the_resolved_palette() {
        for theme in THEMES {
            let custom = palette(theme.id);
            for (source, roles) in [
                (theme.light, custom.light.resolve(egui::Theme::Light)),
                (theme.dark, custom.dark.resolve(egui::Theme::Dark)),
            ] {
                if let Some(source) = source {
                    assert_eq!(
                        roles.primary_pressed, source.primary_pressed,
                        "{}",
                        theme.name
                    );
                    assert_eq!(roles.secondary, source.secondary, "{}", theme.name);
                    assert_eq!(
                        roles.on_secondary,
                        if BASE_THEMES.iter().any(|entry| entry.id == theme.id) {
                            source.on_secondary
                        } else {
                            on_fill(source.secondary, source.on_secondary)
                        },
                        "{}",
                        theme.name
                    );
                }
                for (fill, label) in [
                    (roles.primary, roles.primary_action_text(false)),
                    (roles.primary_pressed, roles.primary_action_text(true)),
                    (roles.secondary, roles.secondary_action_text()),
                ] {
                    assert!(
                        contrast(fill, label) >= 4.5,
                        "{}: {fill:?} {label:?}",
                        theme.name
                    );
                }
            }
        }
    }

    #[test]
    fn new_themes_keep_text_and_controls_readable_in_both_modes() {
        for id in [
            "forest",
            "tidepool",
            "copper",
            "marigold",
            "cranberry",
            "graphite",
            "olive_mist",
            "rose_tide",
        ] {
            let theme = find(id).expect("new theme is selectable by its saved id");
            for (source, dark) in [(theme.light.unwrap(), false), (theme.dark.unwrap(), true)] {
                let roles = overrides(&source, dark);
                let check = |foreground, background, role| {
                    let ratio = contrast(foreground, background);
                    assert!(ratio >= 4.5, "{id} (dark={dark}) {role}: {ratio:.2}:1");
                };
                for surface in [source.background, source.surface, source.surface_raised] {
                    for (foreground, role) in [
                        (source.text_strong, "heading"),
                        (source.text, "body"),
                        (source.text_muted, "muted label"),
                        (roles.primary_text.unwrap(), "primary text"),
                        (source.success, "success text"),
                        (source.danger, "error text"),
                        (source.warning, "warning text"),
                        (source.info, "info text"),
                    ] {
                        check(foreground, surface, role);
                    }
                }
                check(source.on_primary, source.primary, "primary action");
                check(source.on_primary, source.primary_pressed, "pressed action");
                check(source.on_secondary, source.secondary, "secondary action");
                check(
                    roles.primary_text.unwrap(),
                    roles.primary_tint.unwrap(),
                    "selected label",
                );
                check(
                    roles.primary_text.unwrap(),
                    roles.primary_tint_deep.unwrap(),
                    "strong selected label",
                );
                let hero = if dark {
                    roles.primary_deep.unwrap()
                } else {
                    source.primary
                };
                check(Color32::WHITE, hero, "hero title");
                check(roles.primary_soft.unwrap(), hero, "hero details");
                check(roles.accent_text.unwrap(), source.accent, "accent label");
            }
        }
    }

    #[test]
    fn imported_themes_keep_their_seed_colors_and_readable_foregrounds() {
        assert_eq!(THEMES.len(), 56);
        let mut ids = std::collections::HashSet::new();
        assert!(THEMES.iter().all(|theme| ids.insert(theme.id)));
        for (id, dark, expected) in [
            (
                "sunset_glow",
                false,
                [0xEA580C, 0xF97316, 0xFBBF24, 0xFFF7ED, 0xFFFFFF],
            ),
            (
                "midnight_rose",
                true,
                [0x9D174D, 0xE11D48, 0xFB7185, 0x18111B, 0x241923],
            ),
        ] {
            let custom = palette(id);
            let source = if dark {
                custom.dark.resolve(egui::Theme::Dark)
            } else {
                custom.light.resolve(egui::Theme::Light)
            };
            assert_eq!(
                [
                    source.primary,
                    source.secondary,
                    source.accent,
                    source.background,
                    source.surface
                ],
                expected.map(rgb)
            );
        }
        for theme in &THEMES[BASE_THEMES.len()..] {
            let custom = palette(theme.id);
            for roles in [
                custom.light.resolve(egui::Theme::Light),
                custom.dark.resolve(egui::Theme::Dark),
            ] {
                let check = |foreground, background, role| {
                    let ratio = contrast(foreground, background);
                    assert!(ratio >= 4.5, "{} {role}: {ratio:.2}:1", theme.name);
                };
                for surface in [roles.background, roles.surface, roles.surface_alt] {
                    for foreground in [
                        roles.text_strong,
                        roles.text,
                        roles.muted,
                        roles.primary_text,
                        roles.success,
                        roles.danger,
                        roles.warning,
                        roles.info,
                    ] {
                        check(foreground, surface, "screen foreground");
                    }
                }
                for tint in [roles.primary_tint, roles.primary_tint_deep] {
                    check(roles.primary_text, tint, "selected label");
                }
                check(roles.on_primary, roles.primary, "on primary");
                check(roles.on_secondary, roles.secondary, "on secondary");
                check(roles.primary_soft, roles.hero_fill(), "hero detail");
                check(Color32::WHITE, roles.hero_fill(), "hero title");
                check(roles.primary_soft, roles.primary_deep, "deep surface label");
            }
        }
    }

    #[test]
    fn classic_and_unknown_ids_use_the_built_in_palette() {
        assert_eq!(palette("classic"), CustomPalette::default());
        assert_eq!(palette("not-a-theme"), CustomPalette::default());
    }

    #[test]
    fn every_named_theme_sets_both_modes() {
        for theme in THEMES.iter().filter(|theme| theme.id != DEFAULT_THEME) {
            let palette = palette(theme.id);
            assert!(palette.light.primary.is_some(), "{} light", theme.name);
            assert!(palette.dark.primary.is_some(), "{} dark", theme.name);
            assert_ne!(
                palette.light.primary, palette.dark.primary,
                "{} must differ by mode",
                theme.name
            );
        }
    }

    #[test]
    fn derived_accent_text_stays_readable() {
        for theme in THEMES.iter() {
            let palette = palette(theme.id);
            for overrides in [palette.light, palette.dark] {
                let (Some(accent), Some(text)) = (overrides.accent, overrides.accent_text) else {
                    continue;
                };
                assert!(contrast(accent, text) >= 4.5, "{} accent text", theme.name);
            }
        }
    }

    #[test]
    fn primary_soft_stays_readable_on_the_deep_surface() {
        for theme in THEMES.iter() {
            let palette = palette(theme.id);
            for overrides in [palette.light, palette.dark] {
                let (Some(deep), Some(soft)) = (overrides.primary_deep, overrides.primary_soft)
                else {
                    continue;
                };
                assert!(
                    contrast(deep, soft) >= 4.5,
                    "{} soft label on deep brand surface",
                    theme.name
                );
            }
        }
    }

    #[test]
    fn dark_primary_deep_keeps_white_copy_readable() {
        for theme in THEMES.iter().filter(|theme| theme.id != DEFAULT_THEME) {
            let palette = palette(theme.id);
            let Some(deep) = palette.dark.primary_deep else {
                continue;
            };
            assert!(
                contrast(deep, Color32::WHITE) >= 4.5,
                "{} white copy on dark deep surface",
                theme.name
            );
        }
    }
}
