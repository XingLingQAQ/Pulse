use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub mode: ThemeMode,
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

impl Theme {
    pub const fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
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
            text_3: rgb(0x9ca3af),
            ink: rgb(0x18181b),
            ink_inv: rgb(0xffffff),
            danger: rgb(0xdc2626),
        }
    }

    pub const fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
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
            text_3: rgb(0x63636e),
            ink: rgb(0xf4f4f5),
            ink_inv: rgb(0x111113),
            danger: rgb(0xf87171),
        }
    }

    pub fn toggle(&mut self) {
        *self = match self.mode {
            ThemeMode::Light => Self::dark(),
            ThemeMode::Dark => Self::light(),
        };
    }
}
