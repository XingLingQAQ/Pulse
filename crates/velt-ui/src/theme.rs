//! Monochrome light/dark theme tokens and accent palettes for Velt UI.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentColor {
    Mono = 0,
    Cobalt = 1,
    Emerald = 2,
    Orange = 3,
    Multi = 4,
    Violet = 5,
    Custom = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
    Npu,
    History,
}

impl AccentColor {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Cobalt,
            2 => Self::Emerald,
            3 => Self::Orange,
            4 => Self::Multi,
            5 => Self::Violet,
            6 => Self::Custom,
            _ => Self::Mono,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mono => "纯黑白",
            Self::Cobalt => "电光蓝",
            Self::Emerald => "翡翠绿",
            Self::Orange => "博朗朱橙",
            Self::Multi => "多色",
            Self::Violet => "极光紫",
            Self::Custom => "自定义",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub mode: ThemeMode,
    pub accent_color: AccentColor,
    pub custom_accent_hex: Option<u32>,
    pub surface: D2D1_COLOR_F,
    pub sidebar: D2D1_COLOR_F,
    pub panel: D2D1_COLOR_F,
    pub subtle: D2D1_COLOR_F,
    pub track: D2D1_COLOR_F,
    pub hover: D2D1_COLOR_F,
    pub selected: D2D1_COLOR_F,
    pub nav_active: D2D1_COLOR_F,
    pub border: D2D1_COLOR_F,
    pub border_strong: D2D1_COLOR_F,
    pub text_1: D2D1_COLOR_F,
    pub text_2: D2D1_COLOR_F,
    pub text_3: D2D1_COLOR_F,
    pub ink: D2D1_COLOR_F,
    pub ink_inv: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_inv: D2D1_COLOR_F,
    pub accent_soft: D2D1_COLOR_F,
    pub success: D2D1_COLOR_F,
    pub amber: D2D1_COLOR_F,
    pub danger: D2D1_COLOR_F,
}

const fn rgb(hex: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

const fn rgba(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}

const fn accent_palette(
    mode: ThemeMode,
    accent: AccentColor,
) -> (D2D1_COLOR_F, D2D1_COLOR_F, D2D1_COLOR_F) {
    match (mode, accent) {
        (ThemeMode::Light, AccentColor::Mono) => {
            (rgb(0x18181b), rgb(0xffffff), rgba(0x18181b, 0.08))
        }
        (ThemeMode::Dark, AccentColor::Mono) => {
            (rgb(0xf4f4f5), rgb(0x111113), rgba(0xf4f4f5, 0.12))
        }
        (ThemeMode::Light, AccentColor::Cobalt) => {
            (rgb(0x2563eb), rgb(0xffffff), rgba(0x2563eb, 0.12))
        }
        (ThemeMode::Dark, AccentColor::Cobalt) => {
            (rgb(0x3b82f6), rgb(0xffffff), rgba(0x3b82f6, 0.18))
        }
        (ThemeMode::Light, AccentColor::Emerald) => {
            (rgb(0x059669), rgb(0xffffff), rgba(0x059669, 0.12))
        }
        (ThemeMode::Dark, AccentColor::Emerald) => {
            (rgb(0x10b981), rgb(0xffffff), rgba(0x10b981, 0.18))
        }
        (ThemeMode::Light, AccentColor::Orange) => {
            (rgb(0xea580c), rgb(0xffffff), rgba(0xea580c, 0.12))
        }
        (ThemeMode::Dark, AccentColor::Orange) => {
            (rgb(0xf97316), rgb(0xffffff), rgba(0xf97316, 0.18))
        }
        (ThemeMode::Light, AccentColor::Multi) => {
            (rgb(0x3a6898), rgb(0xffffff), rgba(0x3a6898, 0.10))
        }
        (ThemeMode::Dark, AccentColor::Multi) => {
            (rgb(0x6897c8), rgb(0x111113), rgba(0x6897c8, 0.16))
        }
        (ThemeMode::Light, AccentColor::Violet) => {
            (rgb(0x7c3aed), rgb(0xffffff), rgba(0x7c3aed, 0.12))
        }
        (ThemeMode::Dark, AccentColor::Violet) => {
            (rgb(0x8b5cf6), rgb(0xffffff), rgba(0x8b5cf6, 0.18))
        }
        (ThemeMode::Light, AccentColor::Custom) => {
            (rgb(0x2563eb), rgb(0xffffff), rgba(0x2563eb, 0.12))
        }
        (ThemeMode::Dark, AccentColor::Custom) => {
            (rgb(0x3b82f6), rgb(0xffffff), rgba(0x3b82f6, 0.18))
        }
    }
}

impl Theme {
    pub const fn light() -> Self {
        Self::with_accent(ThemeMode::Light, AccentColor::Mono)
    }

    pub const fn dark() -> Self {
        Self::with_accent(ThemeMode::Dark, AccentColor::Mono)
    }

    pub const fn with_accent(mode: ThemeMode, accent_color: AccentColor) -> Self {
        Self::with_custom_accent(mode, accent_color, None)
    }

    pub const fn with_custom_accent(
        mode: ThemeMode,
        accent_color: AccentColor,
        custom_hex: Option<u32>,
    ) -> Self {
        let custom_accent_hex = match custom_hex {
            Some(hex) => Some(hex & 0x00FF_FFFF),
            None => None,
        };
        let (accent, accent_inv, accent_soft) = match (accent_color, custom_accent_hex) {
            (AccentColor::Custom, Some(hex)) => {
                let c = rgb(hex);
                let lum = 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
                let inv = if lum > 0.62 {
                    rgb(0x111113)
                } else {
                    rgb(0xffffff)
                };
                let soft_a = match mode {
                    ThemeMode::Light => 0.12,
                    ThemeMode::Dark => 0.18,
                };
                (c, inv, rgba(hex, soft_a))
            }
            _ => accent_palette(mode, accent_color),
        };
        match mode {
            ThemeMode::Light => Self {
                mode,
                accent_color,
                custom_accent_hex,
                surface: rgb(0xffffff),
                sidebar: rgb(0xfafafa),
                panel: rgb(0xfcfcfd),
                subtle: rgb(0xf4f4f6),
                track: rgb(0xf1f2f4),
                hover: rgb(0xf7f7f8),
                selected: rgb(0xf0f1f4),
                nav_active: rgb(0xeceef1),
                border: rgba(0x0f172a, 0.07),
                border_strong: rgba(0x0f172a, 0.12),
                text_1: rgb(0x111113),
                text_2: rgb(0x52525b),
                text_3: rgb(0x6b7280),
                ink: rgb(0x18181b),
                ink_inv: rgb(0xffffff),
                accent,
                accent_inv,
                accent_soft,
                success: rgb(0x16a34a),
                amber: rgb(0xd97706),
                danger: rgb(0xdc2626),
            },
            ThemeMode::Dark => Self {
                mode,
                accent_color,
                custom_accent_hex,
                surface: rgb(0x16171a),
                sidebar: rgb(0x131416),
                panel: rgb(0x191a1e),
                subtle: rgb(0x202126),
                track: rgb(0x222328),
                hover: rgb(0x1e1f24),
                selected: rgb(0x25272d),
                nav_active: rgb(0x23252b),
                border: rgba(0xffffff, 0.07),
                border_strong: rgba(0xffffff, 0.13),
                text_1: rgb(0xf4f4f5),
                text_2: rgb(0xa1a1aa),
                text_3: rgb(0x8c8c99),
                ink: rgb(0xf4f4f5),
                ink_inv: rgb(0x111113),
                accent,
                accent_inv,
                accent_soft,
                success: rgb(0x4ade80),
                amber: rgb(0xfbbf24),
                danger: rgb(0xf87171),
            },
        }
    }

    pub fn set_accent(&mut self, accent: AccentColor) {
        *self = Self::with_custom_accent(self.mode, accent, self.custom_accent_hex);
    }

    pub const fn metric_color(&self, kind: MetricKind) -> D2D1_COLOR_F {
        if !matches!(self.accent_color, AccentColor::Multi) {
            return self.accent;
        }
        match (self.mode, kind) {
            (ThemeMode::Light, MetricKind::Cpu) => rgb(0x3a6898),
            (ThemeMode::Dark, MetricKind::Cpu) => rgb(0x6897c8),
            (ThemeMode::Light, MetricKind::Memory) => rgb(0x6b5c94),
            (ThemeMode::Dark, MetricKind::Memory) => rgb(0x9b8cc4),
            (ThemeMode::Light, MetricKind::Disk) => rgb(0x2f7a68),
            (ThemeMode::Dark, MetricKind::Disk) => rgb(0x54a38f),
            (ThemeMode::Light, MetricKind::Network) => rgb(0xb36b38),
            (ThemeMode::Dark, MetricKind::Network) => rgb(0xd4905d),
            (ThemeMode::Light, MetricKind::Gpu) => rgb(0x9e4c5d),
            (ThemeMode::Dark, MetricKind::Gpu) => rgb(0xc97686),
            (ThemeMode::Light, MetricKind::Npu) => rgb(0x4b6a88),
            (ThemeMode::Dark, MetricKind::Npu) => rgb(0x7ca2c8),
            (ThemeMode::Light, MetricKind::History) => rgb(0x4a748a),
            (ThemeMode::Dark, MetricKind::History) => rgb(0x7aa2b8),
        }
    }

    pub const fn metric_soft(&self, kind: MetricKind) -> D2D1_COLOR_F {
        let c = self.metric_color(kind);
        let a = match self.mode {
            ThemeMode::Light => 0.08,
            ThemeMode::Dark => 0.14,
        };
        D2D1_COLOR_F {
            r: c.r,
            g: c.g,
            b: c.b,
            a,
        }
    }

    pub fn toggle(&mut self) {
        let next = match self.mode {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        };
        *self = Self::with_custom_accent(next, self.accent_color, self.custom_accent_hex);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_toggle_preserves_accent_and_updates_mode() {
        let mut t = Theme::with_accent(ThemeMode::Light, AccentColor::Cobalt);
        assert_eq!(t.mode, ThemeMode::Light);
        assert_eq!(t.accent_color, AccentColor::Cobalt);
        let light_accent = t.accent;
        t.toggle();
        assert_eq!(t.mode, ThemeMode::Dark);
        assert_eq!(t.accent_color, AccentColor::Cobalt);
        assert_ne!(t.accent.r, light_accent.r);
    }

    #[test]
    fn theme_toggle_and_set_accent_preserve_custom_accent_hex() {
        let mut t =
            Theme::with_custom_accent(ThemeMode::Light, AccentColor::Custom, Some(0xE11D48));
        assert_eq!(t.custom_accent_hex, Some(0xE11D48));
        let expected_r = (0xE1 as f32) / 255.0;
        assert!((t.accent.r - expected_r).abs() < 0.001);

        t.toggle();
        assert_eq!(t.mode, ThemeMode::Dark);
        assert_eq!(t.accent_color, AccentColor::Custom);
        assert_eq!(t.custom_accent_hex, Some(0xE11D48));
        assert!((t.accent.r - expected_r).abs() < 0.001);

        t.set_accent(AccentColor::Cobalt);
        assert_eq!(t.custom_accent_hex, Some(0xE11D48));
        t.set_accent(AccentColor::Custom);
        assert_eq!(t.custom_accent_hex, Some(0xE11D48));
        assert!((t.accent.r - expected_r).abs() < 0.001);
    }

    #[test]
    fn accent_color_from_u8_maps_all_variants() {
        assert_eq!(AccentColor::from_u8(0), AccentColor::Mono);
        assert_eq!(AccentColor::from_u8(1), AccentColor::Cobalt);
        assert_eq!(AccentColor::from_u8(2), AccentColor::Emerald);
        assert_eq!(AccentColor::from_u8(3), AccentColor::Orange);
        assert_eq!(AccentColor::from_u8(4), AccentColor::Multi);
        assert_eq!(AccentColor::from_u8(5), AccentColor::Violet);
        assert_eq!(AccentColor::from_u8(99), AccentColor::Mono);
    }
}
