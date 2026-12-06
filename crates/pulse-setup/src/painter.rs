use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_IMMEDIATELY, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_HARDWARE, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE, D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows_core::w;
use windows_numerics::Vector2;

#[derive(Debug, Clone, Copy, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStyle {
    TitleBar,
    Heading,
    Body,
    BodyMedium,
    Small,
    Button,
}

pub const fn rgb(hex: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

pub const fn rgba(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}

pub struct Palette {
    pub bg: D2D1_COLOR_F,
    pub card: D2D1_COLOR_F,
    pub input_bg: D2D1_COLOR_F,
    pub border: D2D1_COLOR_F,
    pub border_strong: D2D1_COLOR_F,
    pub text_1: D2D1_COLOR_F,
    pub text_2: D2D1_COLOR_F,
    pub text_3: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_hover: D2D1_COLOR_F,
    pub accent_pressed: D2D1_COLOR_F,
    pub secondary_bg: D2D1_COLOR_F,
    pub secondary_hover: D2D1_COLOR_F,
    pub secondary_pressed: D2D1_COLOR_F,
    pub danger: D2D1_COLOR_F,
    pub danger_hover: D2D1_COLOR_F,
    pub success: D2D1_COLOR_F,
    pub ink: D2D1_COLOR_F,
    pub white: D2D1_COLOR_F,
}

pub const PALETTE: Palette = Palette {
    bg: rgb(0xFFFFFF),
    card: rgb(0xFAFAFA),
    input_bg: rgb(0xFFFFFF),
    border: rgba(0x0F172A, 0.08),
    border_strong: rgba(0x0F172A, 0.16),
    text_1: rgb(0x111113),
    text_2: rgb(0x52525B),
    text_3: rgb(0x71717A),
    accent: rgb(0x2563EB),
    accent_hover: rgb(0x1D4ED8),
    accent_pressed: rgb(0x1E40AF),
    secondary_bg: rgb(0xF4F4F6),
    secondary_hover: rgb(0xE4E4E7),
    secondary_pressed: rgb(0xD4D4D8),
    danger: rgb(0xDC2626),
    danger_hover: rgb(0xB91C1C),
    success: rgb(0x16A34A),
    ink: rgb(0x18181B),
    white: rgb(0xFFFFFF),
};

pub struct SetupPainter {
    factory: ID2D1Factory,
    target: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    dpi: u32,
    fmt_titlebar: IDWriteTextFormat,
    fmt_heading: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_body_med: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_button: IDWriteTextFormat,
}

fn make_format(
    dwrite: &IDWriteFactory,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
    center_h: bool,
    center_v: bool,
    wrap: bool,
) -> windows_core::Result<IDWriteTextFormat> {
    // SAFETY: Standard DirectWrite text format initialization with static font family name.
    unsafe {
        let fmt = dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("zh-CN"),
        )?;
        fmt.SetTextAlignment(if center_h {
            DWRITE_TEXT_ALIGNMENT_CENTER
        } else {
            DWRITE_TEXT_ALIGNMENT_LEADING
        })?;
        fmt.SetParagraphAlignment(if center_v {
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER
        } else {
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR
        })?;
        fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        })?;
        if !wrap {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trimming, None);
        }
        Ok(fmt)
    }
}

impl SetupPainter {
    pub fn new(dpi: u32) -> windows_core::Result<Self> {
        // SAFETY: Single-threaded D2D1 and shared DWrite factory creation.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let fmt_titlebar =
                make_format(&dwrite, DWRITE_FONT_WEIGHT_MEDIUM, 12.0, false, true, false)?;
            let fmt_heading = make_format(
                &dwrite,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                18.0,
                false,
                true,
                false,
            )?;
            let fmt_body = make_format(
                &dwrite,
                DWRITE_FONT_WEIGHT_REGULAR,
                13.0,
                false,
                true,
                false,
            )?;
            let fmt_body_med =
                make_format(&dwrite, DWRITE_FONT_WEIGHT_MEDIUM, 13.0, false, true, false)?;
            let fmt_small =
                make_format(&dwrite, DWRITE_FONT_WEIGHT_REGULAR, 11.5, false, true, true)?;
            let fmt_button =
                make_format(&dwrite, DWRITE_FONT_WEIGHT_MEDIUM, 13.0, true, true, false)?;
            Ok(Self {
                factory,
                target: None,
                brush: None,
                dpi: dpi.max(96),
                fmt_titlebar,
                fmt_heading,
                fmt_body,
                fmt_body_med,
                fmt_small,
                fmt_button,
            })
        }
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi.max(96);
        if let Some(target) = &self.target {
            // SAFETY: Valid render target DPI update.
            unsafe {
                target.SetDpi(self.dpi as f32, self.dpi as f32);
            }
        }
    }

    fn ensure_target(&mut self, hwnd: HWND) -> windows_core::Result<()> {
        let mut rc = RECT::default();
        // SAFETY: hwnd is a valid window handle.
        unsafe {
            GetClientRect(hwnd, &mut rc)?;
        }
        let width = (rc.right - rc.left).max(1) as u32;
        let height = (rc.bottom - rc.top).max(1) as u32;

        if let Some(target) = &self.target {
            // SAFETY: Resizes existing render target to match current client area.
            unsafe {
                let _ = target.Resize(&D2D_SIZE_U { width, height });
            }
            return Ok(());
        }

        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width, height },
            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
        };
        let pixel_format = D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        };

        // Hardware-first with automatic software rasterization fallback.
        let mut rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_HARDWARE,
            pixelFormat: pixel_format,
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
            ..Default::default()
        };
        // SAFETY: Creates D2D HWND render target and solid brush.
        let target = unsafe {
            match self.factory.CreateHwndRenderTarget(&rt_props, &hwnd_props) {
                Ok(t) => t,
                Err(_) => {
                    rt_props.r#type = D2D1_RENDER_TARGET_TYPE_SOFTWARE;
                    self.factory
                        .CreateHwndRenderTarget(&rt_props, &hwnd_props)?
                }
            }
        };
        // SAFETY: Configures ClearType and antialiasing on the newly created render target.
        unsafe {
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            let brush = target.CreateSolidColorBrush(&PALETTE.ink, None)?;
            self.target = Some(target);
            self.brush = Some(brush);
        }
        Ok(())
    }

    pub fn draw<F>(&mut self, hwnd: HWND, render: F)
    where
        F: FnOnce(&DrawCtx<'_>),
    {
        if self.ensure_target(hwnd).is_err() {
            return;
        }
        let Some(target) = &self.target else {
            return;
        };
        let Some(brush) = &self.brush else {
            return;
        };
        // SAFETY: BeginDraw / EndDraw bracket all D2D draw commands; recreates target on device loss.
        unsafe {
            target.BeginDraw();
            let ctx = DrawCtx {
                factory: &self.factory,
                target,
                brush,
                fmt_titlebar: &self.fmt_titlebar,
                fmt_heading: &self.fmt_heading,
                fmt_body: &self.fmt_body,
                fmt_body_med: &self.fmt_body_med,
                fmt_small: &self.fmt_small,
                fmt_button: &self.fmt_button,
            };
            render(&ctx);
            if target.EndDraw(None, None).is_err() {
                self.target = None;
                self.brush = None;
            }
        }
    }
}

pub struct DrawCtx<'a> {
    factory: &'a ID2D1Factory,
    target: &'a ID2D1HwndRenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    fmt_titlebar: &'a IDWriteTextFormat,
    fmt_heading: &'a IDWriteTextFormat,
    fmt_body: &'a IDWriteTextFormat,
    fmt_body_med: &'a IDWriteTextFormat,
    fmt_small: &'a IDWriteTextFormat,
    fmt_button: &'a IDWriteTextFormat,
}

impl DrawCtx<'_> {
    pub fn clear(&self, color: D2D1_COLOR_F) {
        // SAFETY: Valid render target inside BeginDraw/EndDraw.
        unsafe {
            self.target.Clear(Some(&color));
        }
    }

    pub fn fill_rect(&self, rect: Rect, color: D2D1_COLOR_F) {
        // SAFETY: Valid render target and brush.
        unsafe {
            self.brush.SetColor(&color);
            self.target.FillRectangle(&rect.to_d2d(), self.brush);
        }
    }

    pub fn fill_round_rect(&self, rect: Rect, radius: f32, color: D2D1_COLOR_F) {
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: Valid render target and brush.
        unsafe {
            self.brush.SetColor(&color);
            self.target.FillRoundedRectangle(&rr, self.brush);
        }
    }

    pub fn stroke_round_rect(&self, rect: Rect, radius: f32, width: f32, color: D2D1_COLOR_F) {
        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: Valid render target and brush.
        unsafe {
            self.brush.SetColor(&color);
            self.target
                .DrawRoundedRectangle(&rr, self.brush, width, None);
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: D2D1_COLOR_F) {
        // SAFETY: Valid render target and brush.
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                self.brush,
                width,
                None,
            );
        }
    }

    pub fn draw_text(&self, text: &str, rect: Rect, style: TextStyle, color: D2D1_COLOR_F) {
        let fmt = match style {
            TextStyle::TitleBar => self.fmt_titlebar,
            TextStyle::Heading => self.fmt_heading,
            TextStyle::Body => self.fmt_body,
            TextStyle::BodyMedium => self.fmt_body_med,
            TextStyle::Small => self.fmt_small,
            TextStyle::Button => self.fmt_button,
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: Valid render target, text format, brush, and UTF-16 slice.
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawText(
                &wide,
                fmt,
                &rect.to_d2d(),
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn draw_pulse_logo(&self, rect: Rect) {
        let s = rect.w.min(rect.h);
        let radius = s * 0.24;
        self.fill_round_rect(rect, radius, PALETTE.card);
        self.stroke_round_rect(rect, radius, 1.0, PALETTE.border_strong);

        let scale = s / 512.0;
        let bars = [
            (129.0, 218.0, 44.0, 96.0, PALETTE.ink),
            (199.0, 116.0, 44.0, 280.0, PALETTE.accent),
            (269.0, 176.0, 44.0, 176.0, PALETTE.ink),
            (339.0, 226.0, 44.0, 76.0, rgba(0x18181B, 0.82)),
        ];
        for (bx, by, bw, bh, color) in bars {
            let r = Rect::new(
                rect.x + bx * scale,
                rect.y + by * scale,
                (bw * scale).max(1.5),
                (bh * scale).max(2.0),
            );
            self.fill_round_rect(r, (bw * scale) * 0.5, color);
        }
    }

    pub fn draw_checkmark(&self, rect: Rect, stroke_width: f32, color: D2D1_COLOR_F) {
        // SAFETY: PathGeometry open/sink/close within BeginDraw/EndDraw.
        unsafe {
            let Ok(geo) = self.factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geo.Open() else {
                return;
            };
            let p0 = Vector2 {
                X: rect.x + rect.w * 0.22,
                Y: rect.y + rect.h * 0.52,
            };
            let p1 = Vector2 {
                X: rect.x + rect.w * 0.43,
                Y: rect.y + rect.h * 0.72,
            };
            let p2 = Vector2 {
                X: rect.x + rect.w * 0.78,
                Y: rect.y + rect.h * 0.30,
            };
            sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p1);
            sink.AddLine(p2);
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_ok() {
                self.brush.SetColor(&color);
                self.target
                    .DrawGeometry(&geo, self.brush, stroke_width, None);
            }
        }
    }
}
