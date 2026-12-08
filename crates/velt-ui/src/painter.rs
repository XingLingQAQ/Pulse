//! Safe Direct2D/DirectWrite drawing wrapper with hardware-first / software-fallback rendering,
//! bounded bitmap & text-width caches, and reusable UTF-16 scratch buffers.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};

use velt_core::IconPixels;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_CUSTOM, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINE_JOIN_ROUND,
    D2D1_PRESENT_OPTIONS_IMMEDIATELY, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_HARDWARE, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE, D2D1CreateFactory,
    ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1PathGeometry, ID2D1SolidColorBrush,
    ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows_core::{BOOL, PCWSTR, w};
use windows_numerics::Vector2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderPreference {
    Auto,
    Hardware,
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderBackend {
    Hardware,
    Software,
}

impl RenderBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hardware => "硬件加速",
            Self::Software => "软件渲染",
        }
    }
}

#[derive(Clone, Copy)]
pub struct ChartColors {
    pub stroke: D2D1_COLOR_F,
    pub fill: D2D1_COLOR_F,
    pub grid: D2D1_COLOR_F,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarIcon {
    Processes,
    Performance,
    Startup,
    Users,
    Services,
    Hunter,
    MemoryCleaner,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontStyle {
    Body,
    BodyMedium,
    Small,
    SmallMono,
    SmallMonoWrap,
    KpiValue,
    Brand,
    Mono,
}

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

    pub fn intersect(self, other: Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        if x1 > x0 && y1 > y0 {
            Some(Self::new(x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }

    fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x.round(),
            top: self.y.round(),
            right: (self.x + self.w).round(),
            bottom: (self.y + self.h).round(),
        }
    }
}

struct ChartGeometry {
    key: (u64, [u32; 5]),
    area: ID2D1PathGeometry,
    line: ID2D1PathGeometry,
}

const MAX_BITMAP_UPLOADS_PER_FRAME: u8 = 4;
const MAX_COLD_TEXT_MEASURES_PER_FRAME: u8 = 16;

pub struct Painter {
    charts: RefCell<[Option<ChartGeometry>; 3]>,
    pixel_size: (u32, u32),
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    target: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    dashed_style: Option<ID2D1StrokeStyle>,
    round_style: Option<ID2D1StrokeStyle>,
    bitmap_cache: HashMap<String, Option<ID2D1Bitmap>>,
    bitmap_order: VecDeque<String>,
    bitmap_uploads_this_frame: Cell<u8>,
    deferred_bitmap_uploads: Cell<bool>,
    text_width_cache: RefCell<[HashMap<String, f32>; 8]>,
    text_width_order: RefCell<[VecDeque<String>; 8]>,
    cold_text_measures_this_frame: Cell<u8>,
    deferred_text_measures: Cell<bool>,
    utf16_buf: RefCell<Vec<u16>>,
    bgra_buf: RefCell<Vec<u8>>,
    aa_mode: Cell<Option<D2D1_ANTIALIAS_MODE>>,
    text_aligns: Cell<[u8; 8]>,
    backend: RenderBackend,
    render_pref: RenderPreference,
    dpi: u32,
    font_scale_pct: u8,
    fmt_body: IDWriteTextFormat,
    fmt_body_med: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_small_mono: IDWriteTextFormat,
    fmt_small_mono_wrap: IDWriteTextFormat,
    fmt_kpi: IDWriteTextFormat,
    fmt_brand: IDWriteTextFormat,
    fmt_mono: IDWriteTextFormat,
}

fn make_format(
    dwrite: &IDWriteFactory,
    family: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
    wrap: bool,
) -> windows_core::Result<IDWriteTextFormat> {
    // SAFETY: DirectWrite factory creates immutable-layout text format with static font name.
    unsafe {
        let fmt = dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("zh-CN"),
        )?;
        if wrap {
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
        } else {
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        }
        let trimming_sign = dwrite.CreateEllipsisTrimmingSign(&fmt)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        fmt.SetTrimming(&trimming, Some(&trimming_sign))?;
        Ok(fmt)
    }
}

#[allow(clippy::type_complexity)]
fn build_formats(
    dwrite: &IDWriteFactory,
    ui_font: PCWSTR,
    mono_font: PCWSTR,
    scale_pct: u8,
) -> windows_core::Result<(
    IDWriteTextFormat,
    IDWriteTextFormat,
    IDWriteTextFormat,
    IDWriteTextFormat,
    IDWriteTextFormat,
    IDWriteTextFormat,
    IDWriteTextFormat,
    IDWriteTextFormat,
)> {
    let s = (scale_pct as f32) / 100.0;
    Ok((
        make_format(dwrite, ui_font, DWRITE_FONT_WEIGHT_REGULAR, 13.0 * s, false)?,
        make_format(dwrite, ui_font, DWRITE_FONT_WEIGHT_MEDIUM, 13.0 * s, false)?,
        make_format(dwrite, ui_font, DWRITE_FONT_WEIGHT_REGULAR, 11.0 * s, false)?,
        make_format(
            dwrite,
            mono_font,
            DWRITE_FONT_WEIGHT_REGULAR,
            11.0 * s,
            false,
        )?,
        make_format(
            dwrite,
            mono_font,
            DWRITE_FONT_WEIGHT_REGULAR,
            11.0 * s,
            true,
        )?,
        make_format(
            dwrite,
            ui_font,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            19.0 * s,
            false,
        )?,
        make_format(
            dwrite,
            ui_font,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            14.0 * s,
            false,
        )?,
        make_format(
            dwrite,
            mono_font,
            DWRITE_FONT_WEIGHT_REGULAR,
            12.0 * s,
            false,
        )?,
    ))
}

impl Painter {
    pub fn new(dpi: u32) -> windows_core::Result<Self> {
        // SAFETY: Standard D2D1 & DirectWrite factory initialization.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let ui_font = w!("Microsoft YaHei UI");
            let mono_font = w!("Cascadia Mono");
            let (
                fmt_body,
                fmt_body_med,
                fmt_small,
                fmt_small_mono,
                fmt_small_mono_wrap,
                fmt_kpi,
                fmt_brand,
                fmt_mono,
            ) = build_formats(&dwrite, ui_font, mono_font, 100)?;

            let dashed_props = D2D1_STROKE_STYLE_PROPERTIES {
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                ..Default::default()
            };
            let dashed_style = factory
                .CreateStrokeStyle(&dashed_props, Some(&[5.0, 4.0]))
                .ok();
            let round_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                ..Default::default()
            };
            let round_style = factory.CreateStrokeStyle(&round_props, None).ok();
            Ok(Self {
                charts: RefCell::new(std::array::from_fn(|_| None)),
                pixel_size: (0, 0),
                factory,
                dwrite,
                target: None,
                brush: None,
                dashed_style,
                round_style,
                bitmap_cache: HashMap::new(),
                bitmap_order: VecDeque::new(),
                bitmap_uploads_this_frame: Cell::new(0),
                deferred_bitmap_uploads: Cell::new(false),
                text_width_cache: RefCell::new(std::array::from_fn(|_| HashMap::new())),
                text_width_order: RefCell::new(std::array::from_fn(|_| VecDeque::new())),
                cold_text_measures_this_frame: Cell::new(0),
                deferred_text_measures: Cell::new(false),
                utf16_buf: RefCell::new(Vec::with_capacity(512)),
                bgra_buf: RefCell::new(Vec::with_capacity(4096)),
                aa_mode: Cell::new(None),
                text_aligns: Cell::new([u8::MAX; 8]),
                backend: RenderBackend::Hardware,
                render_pref: RenderPreference::Auto,
                dpi: dpi.max(96),
                font_scale_pct: 100,
                fmt_body,
                fmt_body_med,
                fmt_small,
                fmt_small_mono,
                fmt_small_mono_wrap,
                fmt_kpi,
                fmt_brand,
                fmt_mono,
            })
        }
    }

    pub fn font_scale(&self) -> f32 {
        self.font_scale_pct as f32 / 100.0
    }

    pub fn set_font_scale(&mut self, scale_pct: u8) {
        let clamped = match scale_pct {
            95 | 100 | 110 => scale_pct,
            _ => 100,
        };
        if self.font_scale_pct == clamped {
            return;
        }
        let ui_font = w!("Microsoft YaHei UI");
        let mono_font = w!("Cascadia Mono");
        if let Ok((b, bm, s, sm, smw, kpi, br, m)) =
            build_formats(&self.dwrite, ui_font, mono_font, clamped)
        {
            self.font_scale_pct = clamped;
            self.fmt_body = b;
            self.fmt_body_med = bm;
            self.fmt_small = s;
            self.fmt_small_mono = sm;
            self.fmt_small_mono_wrap = smw;
            self.fmt_kpi = kpi;
            self.fmt_brand = br;
            self.fmt_mono = m;
            self.text_aligns.set([u8::MAX; 8]);
            for map in self.text_width_cache.borrow_mut().iter_mut() {
                map.clear();
            }
            for order in self.text_width_order.borrow_mut().iter_mut() {
                order.clear();
            }
        }
    }

    pub fn backend(&self) -> RenderBackend {
        self.backend
    }

    pub fn render_preference(&self) -> RenderPreference {
        self.render_pref
    }

    pub fn set_render_preference(&mut self, pref: RenderPreference) {
        if self.render_pref != pref {
            self.render_pref = pref;
            self.discard_resources();
        }
    }

    pub fn toggle_software(&mut self) {
        let next = match self.render_pref {
            RenderPreference::Software => RenderPreference::Auto,
            _ => RenderPreference::Software,
        };
        self.set_render_preference(next);
    }

    pub fn discard_resources(&mut self) {
        self.bitmap_cache.clear();
        self.bitmap_cache.shrink_to_fit();
        self.bitmap_order.clear();
        self.bitmap_order.shrink_to_fit();
        for cache in self.text_width_cache.get_mut() {
            cache.clear();
            cache.shrink_to_fit();
        }
        for order in self.text_width_order.get_mut() {
            order.clear();
            order.shrink_to_fit();
        }
        let wide = self.utf16_buf.get_mut();
        wide.clear();
        wide.shrink_to(512);
        let bgra = self.bgra_buf.get_mut();
        bgra.clear();
        bgra.shrink_to(4096);
        *self.charts.get_mut() = std::array::from_fn(|_| None);
        self.pixel_size = (0, 0);
        self.aa_mode.set(None);
        self.brush = None;
        self.target = None;
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi.max(96);
        if let Some(target) = &self.target {
            // SAFETY: target is a live ID2D1HwndRenderTarget owned by self; dpi >= 96.
            unsafe {
                target.SetDpi(self.dpi as f32, self.dpi as f32);
            }
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 || self.pixel_size == (width, height) {
            return;
        }
        if let Some(target) = &self.target {
            self.pixel_size = (width, height);
            let size = D2D_SIZE_U { width, height };
            // SAFETY: target is a live ID2D1HwndRenderTarget and size is non-zero.
            unsafe {
                if target.Resize(&size).is_err() {
                    self.discard_resources();
                }
            }
        }
    }

    pub fn ensure_target(&mut self, hwnd: HWND) -> windows_core::Result<()> {
        if self.target.is_some() {
            return Ok(());
        }

        let mut rc = RECT::default();
        // SAFETY: hwnd is a valid window handle and rc is a stack-allocated RECT.
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
        }
        let width = (rc.right - rc.left).max(1) as u32;
        let height = (rc.bottom - rc.top).max(1) as u32;

        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width, height },
            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
        };

        let make_props = |rt_type| D2D1_RENDER_TARGET_PROPERTIES {
            r#type: rt_type,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
            ..Default::default()
        };

        // Hardware first; automatically fall back to Direct2D software rasterization (headless Server / RDP).
        let (target, backend) = match self.render_pref {
            RenderPreference::Software => {
                // SAFETY: self.factory is a live ID2D1Factory; props and hwnd_props are valid stack structs.
                let sw = unsafe {
                    self.factory.CreateHwndRenderTarget(
                        &make_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE),
                        &hwnd_props,
                    )?
                };
                (sw, RenderBackend::Software)
            }
            RenderPreference::Hardware | RenderPreference::Auto => {
                // SAFETY: self.factory is a live ID2D1Factory; props and hwnd_props are valid stack structs.
                let hw = unsafe {
                    self.factory.CreateHwndRenderTarget(
                        &make_props(D2D1_RENDER_TARGET_TYPE_HARDWARE),
                        &hwnd_props,
                    )
                };
                match hw {
                    Ok(t) => (t, RenderBackend::Hardware),
                    Err(_) => {
                        // SAFETY: self.factory is a live ID2D1Factory; software fallback uses valid stack structs.
                        let sw = unsafe {
                            self.factory.CreateHwndRenderTarget(
                                &make_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE),
                                &hwnd_props,
                            )?
                        };
                        (sw, RenderBackend::Software)
                    }
                }
            }
        };

        // SAFETY: target was just created above and is valid on the UI thread.
        unsafe {
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
        }
        // SAFETY: target is valid and the brush color struct lives for the duration of the call.
        let brush = unsafe {
            target.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
                None,
            )?
        };

        self.pixel_size = (width, height);
        self.target = Some(target);
        self.brush = Some(brush);
        self.backend = backend;
        Ok(())
    }

    pub fn begin(&mut self, hwnd: HWND, clear_color: D2D1_COLOR_F) -> windows_core::Result<()> {
        self.ensure_target(hwnd)?;
        self.aa_mode.set(None);
        self.bitmap_uploads_this_frame.set(0);
        self.deferred_bitmap_uploads.set(false);
        self.cold_text_measures_this_frame.set(0);
        self.deferred_text_measures.set(false);
        if let Some(target) = &self.target {
            // SAFETY: target is a live ID2D1HwndRenderTarget; BeginDraw/Clear are paired with end().
            unsafe {
                target.BeginDraw();
                target.Clear(Some(&clear_color));
            }
        }
        Ok(())
    }

    pub fn end(&mut self) {
        if let Some(target) = &self.target {
            // SAFETY: target is a live ID2D1HwndRenderTarget with an active BeginDraw frame.
            let res = unsafe { target.EndDraw(None, None) };
            if res.is_err() {
                self.discard_resources();
            }
        }
    }

    fn set_color(
        &self,
        color: D2D1_COLOR_F,
    ) -> Option<(&ID2D1HwndRenderTarget, &ID2D1SolidColorBrush)> {
        let target = self.target.as_ref()?;
        let brush = self.brush.as_ref()?;
        // SAFETY: brush is a live ID2D1SolidColorBrush owned by self.
        unsafe {
            brush.SetColor(&color);
        }
        Some((target, brush))
    }

    fn set_aa_mode(&self, target: &ID2D1HwndRenderTarget, mode: D2D1_ANTIALIAS_MODE) {
        if self.aa_mode.get() != Some(mode) {
            self.aa_mode.set(Some(mode));
            // SAFETY: target is a live ID2D1HwndRenderTarget owned by self.
            unsafe {
                target.SetAntialiasMode(mode);
            }
        }
    }

    pub fn fill_rect(&self, rect: Rect, color: D2D1_COLOR_F) {
        if let Some((target, brush)) = self.set_color(color) {
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_ALIASED);
            // SAFETY: target and brush are live resources from the same render target.
            unsafe {
                target.FillRectangle(&rect.to_d2d(), brush);
            }
        }
    }

    pub fn fill_rounded_rect(&self, rect: Rect, radius: f32, color: D2D1_COLOR_F) {
        if let Some((target, brush)) = self.set_color(color) {
            let rr = D2D1_ROUNDED_RECT {
                rect: rect.to_d2d(),
                radiusX: radius,
                radiusY: radius,
            };
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target and brush are live; rr contains finite UI coordinates.
            unsafe {
                target.FillRoundedRectangle(&rr, brush);
            }
        }
    }

    pub fn stroke_rounded_rect(&self, rect: Rect, radius: f32, width: f32, color: D2D1_COLOR_F) {
        if let Some((target, brush)) = self.set_color(color) {
            let rr = D2D1_ROUNDED_RECT {
                rect: rect.to_d2d(),
                radiusX: radius,
                radiusY: radius,
            };
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target and brush are live; rr contains finite UI coordinates.
            unsafe {
                target.DrawRoundedRectangle(&rr, brush, width, None);
            }
        }
    }

    pub fn draw_shadow_rounded_rect(&self, rect: Rect, radius: f32, alpha_scale: f32) {
        for (expand, alpha) in [(6.0, 0.035), (3.0, 0.06), (1.0, 0.09)] {
            let sr = Rect::new(
                rect.x - expand,
                rect.y - expand + 2.0,
                rect.w + expand * 2.0,
                rect.h + expand * 2.0,
            );
            self.fill_rounded_rect(
                sr,
                radius + expand * 0.5,
                D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: alpha * alpha_scale,
                },
            );
        }
    }

    pub fn draw_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: D2D1_COLOR_F) {
        if let Some((target, brush)) = self.set_color(color) {
            self.set_aa_mode(
                target,
                if x0 == x1 || y0 == y1 {
                    D2D1_ANTIALIAS_MODE_ALIASED
                } else {
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE
                },
            );
            // SAFETY: target and brush are live resources from the same render target.
            unsafe {
                target.DrawLine(
                    Vector2 { X: x0, Y: y0 },
                    Vector2 { X: x1, Y: y1 },
                    brush,
                    width,
                    None,
                );
            }
        }
    }

    pub fn draw_sparkline(
        &self,
        rect: Rect,
        values: &[f32],
        max_val: f32,
        width: f32,
        color: D2D1_COLOR_F,
    ) {
        if values.len() < 2 || rect.w <= 2.0 || rect.h <= 2.0 {
            return;
        }
        let max_v = max_val.max(1.0);
        let step_x = rect.w / (values.len() - 1) as f32;
        if let Some((target, brush)) = self.set_color(color) {
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target and brush are active render resources from the same target.
            unsafe {
                let mut prev = Vector2 {
                    X: rect.x,
                    Y: rect.y + rect.h - (values[0].clamp(0.0, max_v) / max_v) * rect.h,
                };
                for (i, &v) in values.iter().enumerate().skip(1) {
                    let cur = Vector2 {
                        X: rect.x + i as f32 * step_x,
                        Y: rect.y + rect.h - (v.clamp(0.0, max_v) / max_v) * rect.h,
                    };
                    target.DrawLine(prev, cur, brush, width, None);
                    prev = cur;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_ring_progress(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        pct: f32,
        track: D2D1_COLOR_F,
        fill: D2D1_COLOR_F,
    ) {
        const SEGS: usize = 24;
        let step = std::f32::consts::TAU / SEGS as f32;
        let start = -std::f32::consts::FRAC_PI_2;
        let draw_arc = |segs: usize, color: D2D1_COLOR_F| {
            if segs == 0 {
                return;
            }
            if let Some((target, brush)) = self.set_color(color) {
                self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                // SAFETY: target and brush are active render resources from the same target.
                unsafe {
                    let mut a = start;
                    let mut prev = Vector2 {
                        X: cx + radius * a.cos(),
                        Y: cy + radius * a.sin(),
                    };
                    for _ in 0..segs {
                        a += step;
                        let cur = Vector2 {
                            X: cx + radius * a.cos(),
                            Y: cy + radius * a.sin(),
                        };
                        target.DrawLine(prev, cur, brush, thickness, None);
                        prev = cur;
                    }
                }
            }
        };
        draw_arc(SEGS, track);
        let active_segs = ((pct.clamp(0.0, 100.0) / 100.0) * SEGS as f32).round() as usize;
        draw_arc(active_segs.min(SEGS), fill);
    }

    pub fn draw_dashed_rect(
        &self,
        rect: Rect,
        _dash: f32,
        _gap: f32,
        width: f32,
        color: D2D1_COLOR_F,
    ) {
        if let Some((target, brush)) = self.set_color(color) {
            let rr = D2D1_ROUNDED_RECT {
                rect: Rect::new(
                    rect.x + 0.5,
                    rect.y + 0.5,
                    (rect.w - 1.0).max(1.0),
                    (rect.h - 1.0).max(1.0),
                )
                .to_d2d(),
                radiusX: 7.0,
                radiusY: 7.0,
            };
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target and brush are active; dashed_style is an immutable factory resource.
            unsafe {
                target.DrawRoundedRectangle(&rr, brush, width, self.dashed_style.as_ref());
            }
        }
    }

    pub fn push_clip(&self, rect: Rect) {
        if let Some(target) = &self.target {
            // SAFETY: target is active between begin() and end(); paired with pop_clip().
            unsafe {
                target.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left: rect.x,
                        top: rect.y,
                        right: rect.x + rect.w,
                        bottom: rect.y + rect.h,
                    },
                    D2D1_ANTIALIAS_MODE_ALIASED,
                );
            }
        }
    }

    pub fn pop_clip(&self) {
        if let Some(target) = &self.target {
            // SAFETY: Paired with push_clip() on the active render target.
            unsafe {
                target.PopAxisAlignedClip();
            }
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        if let Some((target, brush)) = self.set_color(color) {
            let ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target and brush are live; ellipse contains UI coordinates.
            unsafe {
                target.FillEllipse(&ellipse, brush);
            }
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, width: f32, color: D2D1_COLOR_F) {
        if let Some((target, brush)) = self.set_color(color) {
            let ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target and brush are live; ellipse contains UI coordinates.
            unsafe {
                target.DrawEllipse(&ellipse, brush, width, self.round_style.as_ref());
            }
        }
    }

    fn draw_round_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: D2D1_COLOR_F) {
        if let Some((target, brush)) = self.set_color(color) {
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target, brush, and optional round_style are live resources from the same factory.
            unsafe {
                target.DrawLine(
                    Vector2 { X: x0, Y: y0 },
                    Vector2 { X: x1, Y: y1 },
                    brush,
                    width,
                    self.round_style.as_ref(),
                );
            }
        }
    }

    fn draw_round_polyline(&self, pts: &[(f32, f32)], width: f32, color: D2D1_COLOR_F) {
        if pts.len() < 2 {
            return;
        }
        if let Some((target, brush)) = self.set_color(color) {
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: target, brush, and optional round_style are live resources from the same factory.
            unsafe {
                for win in pts.windows(2) {
                    target.DrawLine(
                        Vector2 {
                            X: win[0].0,
                            Y: win[0].1,
                        },
                        Vector2 {
                            X: win[1].0,
                            Y: win[1].1,
                        },
                        brush,
                        width,
                        self.round_style.as_ref(),
                    );
                }
            }
        }
    }

    pub fn draw_sidebar_icon(&self, icon: SidebarIcon, rect: Rect, color: D2D1_COLOR_F) {
        let side = rect.w.min(rect.h).max(1.0);
        let s = side / 16.0;
        let ox = rect.x + (rect.w - side) * 0.5;
        let oy = rect.y + (rect.h - side) * 0.5;
        let px = |x: f32| ox + x * s;
        let py = |y: f32| oy + y * s;
        let stroke = (1.4 * s).max(1.1);

        match icon {
            SidebarIcon::Processes => {
                self.stroke_rounded_rect(
                    Rect::new(px(2.0), py(5.0), 9.0 * s, 9.0 * s),
                    1.6 * s,
                    stroke,
                    color,
                );
                self.draw_round_line(px(2.4), py(7.6), px(10.6), py(7.6), stroke * 0.85, color);
                let back = [
                    (px(5.0), py(4.6)),
                    (px(5.0), py(2.4)),
                    (px(13.6), py(2.4)),
                    (px(13.6), py(11.0)),
                    (px(11.4), py(11.0)),
                ];
                self.draw_round_polyline(&back, stroke, color);
            }
            SidebarIcon::Performance => {
                let pulse = [
                    (px(1.5), py(9.0)),
                    (px(4.2), py(9.0)),
                    (px(6.2), py(3.2)),
                    (px(8.8), py(12.8)),
                    (px(10.8), py(6.2)),
                    (px(12.2), py(9.0)),
                    (px(14.5), py(9.0)),
                ];
                self.draw_round_polyline(&pulse, stroke, color);
            }
            SidebarIcon::Startup => {
                self.draw_round_line(px(8.0), py(11.0), px(8.0), py(2.4), stroke, color);
                let head = [(px(4.6), py(5.8)), (px(8.0), py(2.4)), (px(11.4), py(5.8))];
                self.draw_round_polyline(&head, stroke, color);
                self.draw_round_line(px(3.2), py(13.4), px(12.8), py(13.4), stroke, color);
            }
            SidebarIcon::Users => {
                self.stroke_circle(px(8.0), py(5.2), 2.5 * s, stroke, color);
                let shoulders = [
                    (px(2.8), py(13.4)),
                    (px(3.6), py(11.1)),
                    (px(5.5), py(10.0)),
                    (px(10.5), py(10.0)),
                    (px(12.4), py(11.1)),
                    (px(13.2), py(13.4)),
                ];
                self.draw_round_polyline(&shoulders, stroke, color);
            }
            SidebarIcon::Services => {
                self.stroke_rounded_rect(
                    Rect::new(px(2.4), py(2.4), 4.6 * s, 4.6 * s),
                    1.1 * s,
                    stroke,
                    color,
                );
                self.stroke_rounded_rect(
                    Rect::new(px(2.4), py(9.0), 4.6 * s, 4.6 * s),
                    1.1 * s,
                    stroke,
                    color,
                );
                self.stroke_rounded_rect(
                    Rect::new(px(9.0), py(9.0), 4.6 * s, 4.6 * s),
                    1.1 * s,
                    stroke,
                    color,
                );
                self.stroke_rounded_rect(
                    Rect::new(px(9.5), py(1.9), 4.6 * s, 4.6 * s),
                    1.1 * s,
                    stroke,
                    color,
                );
            }
            SidebarIcon::Hunter => {
                self.stroke_circle(px(6.8), py(6.8), 4.2 * s, stroke, color);
                self.draw_round_line(px(9.9), py(9.9), px(13.8), py(13.8), stroke * 1.1, color);
                self.fill_circle(px(6.8), py(6.8), 1.2 * s, color);
            }
            SidebarIcon::MemoryCleaner => {
                self.stroke_rounded_rect(
                    Rect::new(px(2.0), py(4.8), 11.6 * s, 6.0 * s),
                    1.2 * s,
                    stroke,
                    color,
                );
                for x in [5.0, 7.8, 10.6] {
                    self.draw_round_line(px(x), py(6.6), px(x), py(9.0), stroke * 0.9, color);
                }
                for x in [3.8, 6.4, 9.2, 11.8] {
                    self.draw_round_line(px(x), py(10.8), px(x), py(12.8), stroke * 0.9, color);
                }
                self.draw_round_line(px(12.0), py(2.6), px(14.2), py(2.6), stroke * 0.85, color);
                self.draw_round_line(px(13.1), py(1.5), px(13.1), py(3.7), stroke * 0.85, color);
            }
            SidebarIcon::Settings => {
                self.stroke_circle(px(8.0), py(8.0), 4.0 * s, stroke, color);
                self.stroke_circle(px(8.0), py(8.0), 1.6 * s, stroke, color);
                for i in 0..8 {
                    let angle = i as f32 * std::f32::consts::FRAC_PI_4;
                    let (sin_a, cos_a) = angle.sin_cos();
                    self.draw_round_line(
                        px(8.0 + cos_a * 4.4),
                        py(8.0 + sin_a * 4.4),
                        px(8.0 + cos_a * 6.1),
                        py(8.0 + sin_a * 6.1),
                        stroke,
                        color,
                    );
                }
            }
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        rect: Rect,
        style: FontStyle,
        align: TextAlign,
        color: D2D1_COLOR_F,
    ) {
        let Some((target, brush)) = self.set_color(color) else {
            return;
        };
        let fmt = match style {
            FontStyle::Body => &self.fmt_body,
            FontStyle::BodyMedium => &self.fmt_body_med,
            FontStyle::Small => &self.fmt_small,
            FontStyle::SmallMono => &self.fmt_small_mono,
            FontStyle::SmallMonoWrap => &self.fmt_small_mono_wrap,
            FontStyle::KpiValue => &self.fmt_kpi,
            FontStyle::Brand => &self.fmt_brand,
            FontStyle::Mono => &self.fmt_mono,
        };
        let dwrite_align: DWRITE_TEXT_ALIGNMENT = match align {
            TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        let style_idx = style as usize;
        let align_code = align as u8;
        let mut aligns = self.text_aligns.get();
        if aligns[style_idx] != align_code {
            aligns[style_idx] = align_code;
            self.text_aligns.set(aligns);
            // SAFETY: fmt is a live IDWriteTextFormat owned by self.
            unsafe {
                let _ = fmt.SetTextAlignment(dwrite_align);
            }
        }
        let mut wide = self.utf16_buf.borrow_mut();
        wide.clear();
        wide.extend(text.encode_utf16());
        // SAFETY: wide remains borrowed through DrawText; target, format and brush are live.
        unsafe {
            target.DrawText(
                &wide,
                fmt,
                &rect.to_d2d(),
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn draw_area_chart(
        &self,
        slot: usize,
        revision: u64,
        rect: Rect,
        values: &[f32],
        max_val: f32,
        colors: ChartColors,
    ) {
        let ChartColors { stroke, fill, grid } = colors;
        for i in 1..=4 {
            let y = rect.y + (rect.h / 5.0) * i as f32;
            self.draw_line(rect.x, y, rect.x + rect.w, y, 1.0, grid);
        }
        if values.len() < 2 || max_val <= 0.0 || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }
        let Some(target) = self.target.as_ref() else {
            return;
        };
        let Some(brush) = self.brush.as_ref() else {
            return;
        };

        let pad_y = 10.0;
        let usable_h = (rect.h - pad_y * 2.0).max(1.0);
        let slots = (values.len() - 1).max(1) as f32;
        let step_x = rect.w / slots;

        let point_at = |idx: usize, val: f32| -> Vector2 {
            let norm = (val / max_val).clamp(0.0, 1.0);
            Vector2 {
                X: rect.x + idx as f32 * step_x,
                Y: rect.y + rect.h - pad_y - norm * usable_h,
            }
        };

        let key = (
            revision,
            [
                rect.x.to_bits(),
                rect.y.to_bits(),
                rect.w.to_bits(),
                rect.h.to_bits(),
                max_val.to_bits(),
            ],
        );
        let mut charts = self.charts.borrow_mut();
        let Some(cached) = charts.get_mut(slot) else {
            return;
        };
        if cached.as_ref().is_none_or(|chart| chart.key != key) {
            // SAFETY: factory owns both paths; sinks close before rendering.
            let geometry = unsafe {
                (|| -> windows_core::Result<ChartGeometry> {
                    let area = self.factory.CreatePathGeometry()?;
                    let sink = area.Open()?;
                    let first = point_at(0, values[0]);
                    sink.BeginFigure(
                        Vector2 {
                            X: first.X,
                            Y: rect.y + rect.h,
                        },
                        D2D1_FIGURE_BEGIN_FILLED,
                    );
                    for (idx, &v) in values.iter().enumerate() {
                        sink.AddLine(point_at(idx, v));
                    }
                    sink.AddLine(Vector2 {
                        X: rect.x + rect.w,
                        Y: rect.y + rect.h,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    sink.Close()?;
                    let line = self.factory.CreatePathGeometry()?;
                    let sink = line.Open()?;
                    sink.BeginFigure(first, D2D1_FIGURE_BEGIN_HOLLOW);
                    for (idx, &v) in values.iter().enumerate().skip(1) {
                        sink.AddLine(point_at(idx, v));
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    sink.Close()?;
                    Ok(ChartGeometry { key, area, line })
                })()
            };
            *cached = geometry.ok();
        }
        if let Some(chart) = cached {
            self.set_aa_mode(target, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            // SAFETY: paths are closed and target/brush belong to this painter.
            unsafe {
                if fill.a > 0.0 {
                    brush.SetColor(&fill);
                    target.FillGeometry(&chart.area, brush, None);
                }
                brush.SetColor(&stroke);
                target.DrawGeometry(&chart.line, brush, 1.6, None);
            }
        }
    }

    pub fn dwrite(&self) -> &IDWriteFactory {
        &self.dwrite
    }

    pub fn has_deferred_work(&self) -> bool {
        self.deferred_bitmap_uploads.get() || self.deferred_text_measures.get()
    }

    fn estimate_text_width(&self, text: &str, style: FontStyle) -> f32 {
        let base_size = match style {
            FontStyle::Body | FontStyle::BodyMedium => 13.0,
            FontStyle::Small | FontStyle::SmallMono | FontStyle::SmallMonoWrap => 11.0,
            FontStyle::KpiValue => 19.0,
            FontStyle::Brand => 14.0,
            FontStyle::Mono => 12.0,
        };
        let scale = (self.font_scale_pct as f32) / 100.0;
        let em = base_size * scale;
        let is_mono = matches!(
            style,
            FontStyle::Mono | FontStyle::SmallMono | FontStyle::SmallMonoWrap
        );
        let mut w = 0.0f32;
        for ch in text.chars() {
            w += if ch.is_ascii() {
                if is_mono { em * 0.60 } else { em * 0.54 }
            } else {
                em * 0.96
            };
        }
        w
    }

    pub fn measure_text_width(&self, text: &str, style: FontStyle) -> f32 {
        self.measure_text_width_inner(text, style, false)
    }

    pub fn measure_text_width_budgeted(&self, text: &str, style: FontStyle) -> f32 {
        self.measure_text_width_inner(text, style, true)
    }

    fn measure_text_width_inner(&self, text: &str, style: FontStyle, budgeted: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let style_id = style as usize;
        if let Some(&w) = self.text_width_cache.borrow()[style_id].get(text) {
            return w;
        }
        if budgeted && self.cold_text_measures_this_frame.get() >= MAX_COLD_TEXT_MEASURES_PER_FRAME
        {
            self.deferred_text_measures.set(true);
            return self.estimate_text_width(text, style);
        }
        let fmt = match style {
            FontStyle::Body => &self.fmt_body,
            FontStyle::BodyMedium => &self.fmt_body_med,
            FontStyle::Small => &self.fmt_small,
            FontStyle::SmallMono => &self.fmt_small_mono,
            FontStyle::SmallMonoWrap => &self.fmt_small_mono_wrap,
            FontStyle::KpiValue => &self.fmt_kpi,
            FontStyle::Brand => &self.fmt_brand,
            FontStyle::Mono => &self.fmt_mono,
        };
        let mut wide = self.utf16_buf.borrow_mut();
        wide.clear();
        wide.extend(text.encode_utf16());
        // SAFETY: wide and fmt are valid; metrics is stack-allocated.
        let width = unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, fmt, 4096.0, 64.0) else {
                return 0.0;
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                metrics.widthIncludingTrailingWhitespace
            } else {
                0.0
            }
        };
        if budgeted {
            self.cold_text_measures_this_frame
                .set(self.cold_text_measures_this_frame.get().saturating_add(1));
        }
        let mut cache = self.text_width_cache.borrow_mut();
        let mut order = self.text_width_order.borrow_mut();
        let total_len: usize = cache.iter().map(HashMap::len).sum();
        if (cache[style_id].len() >= 1024 || total_len >= 4096)
            && let Some(oldest) = order[style_id].pop_front()
        {
            cache[style_id].remove(&oldest);
        }
        let key = text.to_owned();
        if !cache[style_id].contains_key(&key) {
            order[style_id].push_back(key.clone());
        }
        cache[style_id].insert(key, width);
        width
    }

    pub fn hit_test_text_offset(&self, text: &str, style: FontStyle, rel_x: f32) -> usize {
        if text.is_empty() || rel_x <= 0.0 {
            return 0;
        }
        let fmt = match style {
            FontStyle::Body => &self.fmt_body,
            FontStyle::BodyMedium => &self.fmt_body_med,
            FontStyle::Small => &self.fmt_small,
            FontStyle::SmallMono => &self.fmt_small_mono,
            FontStyle::SmallMonoWrap => &self.fmt_small_mono_wrap,
            FontStyle::KpiValue => &self.fmt_kpi,
            FontStyle::Brand => &self.fmt_brand,
            FontStyle::Mono => &self.fmt_mono,
        };
        let mut wide = self.utf16_buf.borrow_mut();
        wide.clear();
        wide.extend(text.encode_utf16());
        // SAFETY: wide and fmt are valid; output structs are stack-allocated.
        let u16_pos = unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, fmt, 4096.0, 64.0) else {
                return text.len();
            };
            let mut is_trailing = BOOL(0);
            let mut is_inside = BOOL(0);
            let mut hit = DWRITE_HIT_TEST_METRICS::default();
            if layout
                .HitTestPoint(rel_x, 8.0, &mut is_trailing, &mut is_inside, &mut hit)
                .is_ok()
            {
                hit.textPosition as usize + usize::from(is_trailing.as_bool())
            } else {
                wide.len()
            }
        };
        let mut seen_u16 = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            if seen_u16 >= u16_pos {
                return byte_idx;
            }
            seen_u16 += ch.len_utf16();
        }
        text.len()
    }

    pub fn draw_icon(
        &mut self,
        cache_key: &str,
        pixels: Option<&IconPixels>,
        rect: Rect,
        box_bg: D2D1_COLOR_F,
        box_border: D2D1_COLOR_F,
        fallback_fg: D2D1_COLOR_F,
    ) {
        if !cache_key.is_empty() && !self.bitmap_cache.contains_key(cache_key) {
            if let Some(px) = pixels {
                if self.bitmap_uploads_this_frame.get() >= MAX_BITMAP_UPLOADS_PER_FRAME {
                    self.deferred_bitmap_uploads.set(true);
                } else {
                    self.bitmap_uploads_this_frame
                        .set(self.bitmap_uploads_this_frame.get().saturating_add(1));
                    let bmp = self.upload_rgba_bitmap(px);
                    if self.bitmap_cache.len() == 512
                        && let Some(oldest) = self.bitmap_order.pop_front()
                    {
                        self.bitmap_cache.remove(&oldest);
                    }
                    self.bitmap_order.push_back(cache_key.to_owned());
                    self.bitmap_cache.insert(cache_key.to_owned(), bmp);
                }
            } else {
                if self.bitmap_cache.len() == 512
                    && let Some(oldest) = self.bitmap_order.pop_front()
                {
                    self.bitmap_cache.remove(&oldest);
                }
                self.bitmap_order.push_back(cache_key.to_owned());
                self.bitmap_cache.insert(cache_key.to_owned(), None);
            }
        }

        if let (Some(target), Some(Some(bmp))) = (&self.target, self.bitmap_cache.get(cache_key)) {
            let dest = Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, rect.h - 2.0).to_d2d();
            // SAFETY: bmp was created by this render target; dest is a valid D2D rect.
            unsafe {
                target.DrawBitmap(
                    bmp,
                    Some(&dest),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
            return;
        }

        self.fill_rounded_rect(rect, 5.0, box_bg);
        self.stroke_rounded_rect(rect, 5.0, 1.0, box_border);
        let inner = Rect::new(rect.x + 4.5, rect.y + 4.5, rect.w - 9.0, rect.h - 9.0);
        self.stroke_rounded_rect(inner, 2.0, 1.2, fallback_fg);
        self.fill_circle(
            rect.x + rect.w * 0.5,
            rect.y + rect.h * 0.5,
            1.5,
            fallback_fg,
        );
    }

    fn upload_rgba_bitmap(&self, px: &IconPixels) -> Option<ID2D1Bitmap> {
        let target = self.target.as_ref()?;
        let expected = px.width.checked_mul(px.height)?.checked_mul(4)? as usize;
        if px.width == 0 || px.height == 0 || px.rgba.len() < expected {
            return None;
        }
        let mut bgra = self.bgra_buf.borrow_mut();
        bgra.clear();
        bgra.reserve(expected);
        for chunk in px.rgba[..expected].chunks_exact(4) {
            let a = chunk[3] as u16;
            let r = ((chunk[0] as u16 * a + 127) / 255) as u8;
            let g = ((chunk[1] as u16 * a + 127) / 255) as u8;
            let b = ((chunk[2] as u16 * a + 127) / 255) as u8;
            bgra.extend_from_slice(&[b, g, r, chunk[3]]);
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U {
            width: px.width,
            height: px.height,
        };
        // SAFETY: bgra has exact size width*height*4 matching pitch width*4.
        unsafe { target.CreateBitmap(size, Some(bgra.as_ptr().cast()), px.width * 4, &props) }.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

    #[test]
    fn software_resources_are_bounded_reused_and_recreated() -> windows_core::Result<()> {
        // SAFETY: STATIC is a built-in class; this test owns the hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("Velt painter test"),
                WS_POPUP,
                0,
                0,
                320,
                200,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> windows_core::Result<()> {
            let mut painter = Painter::new(96)?;
            painter.set_render_preference(RenderPreference::Software);
            let color = D2D1_COLOR_F {
                r: 0.3,
                g: 0.4,
                b: 0.5,
                a: 1.0,
            };
            let rect = Rect::new(1.0, 1.0, 100.0, 24.0);
            painter.begin(hwnd, color)?;
            painter.fill_rect(rect, color);
            // SAFETY: begin created a live render target; reads only inspect its draw state.
            unsafe {
                assert_eq!(
                    painter.target.as_ref().map(|t| t.GetAntialiasMode()),
                    Some(D2D1_ANTIALIAS_MODE_ALIASED)
                );
            }
            painter.fill_rounded_rect(rect, 4.0, color);
            // SAFETY: target remains live between begin and end.
            unsafe {
                assert_eq!(
                    painter.target.as_ref().map(|t| t.GetAntialiasMode()),
                    Some(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
                );
            }
            painter.draw_line(0.0, 0.0, 100.0, 0.0, 1.0, color);
            // SAFETY: target remains live between begin and end.
            unsafe {
                assert_eq!(
                    painter.target.as_ref().map(|t| t.GetAntialiasMode()),
                    Some(D2D1_ANTIALIAS_MODE_ALIASED)
                );
            }
            painter.draw_line(0.0, 0.0, 100.0, 100.0, 1.0, color);
            // SAFETY: target remains live between begin and end.
            unsafe {
                assert_eq!(
                    painter.target.as_ref().map(|t| t.GetAntialiasMode()),
                    Some(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
                );
            }
            let label = "进程 😀 e\u{301}";
            let values = [0.0, 50.0, 20.0, 100.0];
            let colors = ChartColors {
                stroke: color,
                fill: color,
                grid: color,
            };
            painter.draw_area_chart(0, 1, rect, &values, 100.0, colors);
            let first = painter.charts.borrow()[0].as_ref().map(|c| c.line.clone());
            painter.draw_area_chart(0, 1, rect, &values, 100.0, colors);
            assert_eq!(
                first,
                painter.charts.borrow()[0].as_ref().map(|c| c.line.clone())
            );
            painter.draw_area_chart(0, 2, rect, &values, 100.0, colors);
            assert_ne!(
                first,
                painter.charts.borrow()[0].as_ref().map(|c| c.line.clone())
            );
            let width = painter.measure_text_width(label, FontStyle::Body);
            assert!(width > 0.0);
            let buffer_ptr = painter.utf16_buf.borrow().as_ptr();
            for _ in 0..60 {
                assert_eq!(painter.measure_text_width(label, FontStyle::Body), width);
                painter.draw_text(label, rect, FontStyle::Body, TextAlign::Left, color);
                assert_eq!(painter.utf16_buf.borrow().as_ptr(), buffer_ptr);
            }
            for idx in 0..1026 {
                painter.measure_text_width(&idx.to_string(), FontStyle::Small);
            }
            assert_eq!(
                painter.text_width_cache.borrow()[FontStyle::Small as usize].len(),
                1024
            );
            assert!(
                !painter.text_width_cache.borrow()[FontStyle::Small as usize].contains_key("0")
            );
            assert!(
                painter.text_width_cache.borrow()[FontStyle::Small as usize].contains_key("1025")
            );
            let pixels = IconPixels {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
            };
            for idx in 0..513 {
                painter.bitmap_uploads_this_frame.set(0);
                painter.draw_icon(&idx.to_string(), Some(&pixels), rect, color, color, color);
            }
            assert_eq!(painter.bitmap_cache.len(), 512);
            assert!(!painter.bitmap_cache.contains_key("0"));
            assert!(painter.bitmap_cache.get("512").is_some_and(Option::is_some));
            painter.end();
            painter.discard_resources();
            assert!(painter.target.is_none());
            assert!(painter.charts.borrow().iter().all(Option::is_none));
            assert!(painter.brush.is_none());
            assert!(painter.bitmap_cache.is_empty());
            assert!(painter.bitmap_order.is_empty());
            assert!(
                painter
                    .text_width_cache
                    .borrow()
                    .iter()
                    .all(HashMap::is_empty)
            );
            assert!(painter.utf16_buf.borrow().capacity() <= 512);
            painter.begin(hwnd, color)?;
            painter.draw_icon("0", Some(&pixels), rect, color, color, color);
            painter.draw_text(label, rect, FontStyle::Body, TextAlign::Left, color);
            assert!(painter.bitmap_cache.get("0").is_some_and(Option::is_some));
            painter.end();

            // Verify per-frame bitmap upload budget and cold text-measure budget amortize bursts.
            painter.discard_resources();
            painter.begin(hwnd, color)?;
            for idx in 0..10 {
                painter.draw_icon(
                    &format!("burst_{idx}"),
                    Some(&pixels),
                    rect,
                    color,
                    color,
                    color,
                );
            }
            assert_eq!(
                painter.bitmap_cache.len(),
                MAX_BITMAP_UPLOADS_PER_FRAME as usize
            );
            assert!(painter.has_deferred_work());
            for idx in 0..20 {
                let w = painter
                    .measure_text_width_budgeted(&format!("服务宿主_{idx}"), FontStyle::Small);
                assert!(w > 0.0);
            }
            assert_eq!(
                painter.text_width_cache.borrow()[FontStyle::Small as usize].len(),
                MAX_COLD_TEXT_MEASURES_PER_FRAME as usize
            );
            assert!(painter.has_deferred_work());
            painter.end();

            for _ in 0..3 {
                painter.begin(hwnd, color)?;
                for idx in 0..10 {
                    painter.draw_icon(
                        &format!("burst_{idx}"),
                        Some(&pixels),
                        rect,
                        color,
                        color,
                        color,
                    );
                }
                for idx in 0..20 {
                    let _ = painter
                        .measure_text_width_budgeted(&format!("服务宿主_{idx}"), FontStyle::Small);
                }
                painter.end();
            }
            assert!(!painter.has_deferred_work());
            assert_eq!(painter.bitmap_cache.len(), 10);
            assert_eq!(
                painter.text_width_cache.borrow()[FontStyle::Small as usize].len(),
                20
            );
            Ok(())
        })();
        // SAFETY: hwnd was created above and is no longer used by the painter.
        unsafe {
            DestroyWindow(hwnd)?;
        }
        result
    }
}
