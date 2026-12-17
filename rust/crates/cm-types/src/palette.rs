use serde::{Deserialize, Serialize};

/// Immutable RGB sRGB color token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MacaronColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl MacaronColor {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
        }
    }

    pub const fn as_argb_u32(self) -> u32 {
        0xFF00_0000 | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub fn to_hex_string(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Computes WCAG 2.1 relative luminance in `[0.0, 1.0]`.
    pub fn relative_luminance(self) -> f64 {
        fn linearize(channel: u8) -> f64 {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linearize(self.r) + 0.7152 * linearize(self.g) + 0.0722 * linearize(self.b)
    }
}

/// Computes WCAG 2.1 contrast ratio between `fg` and `bg` (`1.0..=21.0`).
pub fn wcag_contrast_ratio(fg: MacaronColor, bg: MacaronColor) -> f64 {
    let l1 = fg.relative_luminance();
    let l2 = bg.relative_luminance();
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Semantic pastel trio (foreground text/icon, subtle border, soft tinted surface).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacaronAccent {
    pub fg: MacaronColor,
    pub border: MacaronColor,
    pub bg: MacaronColor,
}

/// Soft Macaron 60-30-10 design system palette tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacaronPalette {
    pub is_dark: bool,
    pub bg_canvas: MacaronColor,
    pub bg_bar: MacaronColor,
    pub bg_card: MacaronColor,
    pub bg_card_selected: MacaronColor,
    pub border_subtle: MacaronColor,
    pub border: MacaronColor,
    pub text_primary: MacaronColor,
    pub text_secondary: MacaronColor,
    pub text_muted: MacaronColor,
    pub accent_primary: MacaronColor,
    pub accent_primary_fg: MacaronColor,
    pub accent_primary_soft: MacaronColor,
    pub mint: MacaronAccent,
    pub sky: MacaronAccent,
    pub peach: MacaronAccent,
    pub sakura: MacaronAccent,
    pub lavender: MacaronAccent,
}

impl MacaronPalette {
    /// **Vanilla Oat Patisserie (Light)** — warm cream & oat surfaces (zero pure `#FFFFFF`).
    pub const LIGHT: Self = Self {
        is_dark: false,
        bg_canvas: MacaronColor::from_hex(0xF7F3EC),
        bg_bar: MacaronColor::from_hex(0xF4EFE7),
        bg_card: MacaronColor::from_hex(0xFCF9F4),
        bg_card_selected: MacaronColor::from_hex(0xEBF4EE),
        border_subtle: MacaronColor::from_hex(0xE5DDD1),
        border: MacaronColor::from_hex(0xD4C8B8),
        text_primary: MacaronColor::from_hex(0x453D3B),
        text_secondary: MacaronColor::from_hex(0x6B615D),
        text_muted: MacaronColor::from_hex(0x827772),
        accent_primary: MacaronColor::from_hex(0x7668A6),
        accent_primary_fg: MacaronColor::from_hex(0xFCF9F4),
        accent_primary_soft: MacaronColor::from_hex(0xEFEBF8),
        mint: MacaronAccent {
            fg: MacaronColor::from_hex(0x2E6E56),
            border: MacaronColor::from_hex(0xBDD9CB),
            bg: MacaronColor::from_hex(0xECF5F0),
        },
        sky: MacaronAccent {
            fg: MacaronColor::from_hex(0x3B658E),
            border: MacaronColor::from_hex(0xC3D7E8),
            bg: MacaronColor::from_hex(0xEEF4FA),
        },
        peach: MacaronAccent {
            fg: MacaronColor::from_hex(0x945328),
            border: MacaronColor::from_hex(0xE5CAB2),
            bg: MacaronColor::from_hex(0xF9F1E8),
        },
        sakura: MacaronAccent {
            fg: MacaronColor::from_hex(0xA64856),
            border: MacaronColor::from_hex(0xE7C4C9),
            bg: MacaronColor::from_hex(0xF9EEF0),
        },
        lavender: MacaronAccent {
            fg: MacaronColor::from_hex(0x655599),
            border: MacaronColor::from_hex(0xD1C7E8),
            bg: MacaronColor::from_hex(0xF2EFF9),
        },
    };

    /// **Midnight Cocoa (Dark)** — warm muted plum-cocoa dark surfaces with soft pastel inks.
    pub const DARK: Self = Self {
        is_dark: true,
        bg_canvas: MacaronColor::from_hex(0x1F1C22),
        bg_bar: MacaronColor::from_hex(0x231F27),
        bg_card: MacaronColor::from_hex(0x2B2731),
        bg_card_selected: MacaronColor::from_hex(0x23332E),
        border_subtle: MacaronColor::from_hex(0x3D3745),
        border: MacaronColor::from_hex(0x51495B),
        text_primary: MacaronColor::from_hex(0xEAE3DC),
        text_secondary: MacaronColor::from_hex(0xBDB4AD),
        text_muted: MacaronColor::from_hex(0x968D88),
        accent_primary: MacaronColor::from_hex(0xB8ACE6),
        accent_primary_fg: MacaronColor::from_hex(0x221D29),
        accent_primary_soft: MacaronColor::from_hex(0x342E45),
        mint: MacaronAccent {
            fg: MacaronColor::from_hex(0x98D4BA),
            border: MacaronColor::from_hex(0x43705D),
            bg: MacaronColor::from_hex(0x22322C),
        },
        sky: MacaronAccent {
            fg: MacaronColor::from_hex(0xA6CCEA),
            border: MacaronColor::from_hex(0x496782),
            bg: MacaronColor::from_hex(0x24303B),
        },
        peach: MacaronAccent {
            fg: MacaronColor::from_hex(0xE6BC98),
            border: MacaronColor::from_hex(0x825F43),
            bg: MacaronColor::from_hex(0x362A22),
        },
        sakura: MacaronAccent {
            fg: MacaronColor::from_hex(0xE6A9B2),
            border: MacaronColor::from_hex(0x824C56),
            bg: MacaronColor::from_hex(0x38252A),
        },
        lavender: MacaronAccent {
            fg: MacaronColor::from_hex(0xC5B7EC),
            border: MacaronColor::from_hex(0x685B8E),
            bg: MacaronColor::from_hex(0x2E283D),
        },
    };

    pub const fn for_dark_mode(is_dark: bool) -> Self {
        if is_dark {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }

    pub const fn accent_by_hue_index(&self, hue_index: u8) -> MacaronAccent {
        match hue_index % 5 {
            0 => self.mint,
            1 => self.sky,
            2 => self.peach,
            3 => self.sakura,
            _ => self.lavender,
        }
    }
}
