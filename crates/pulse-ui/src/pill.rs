//! Direct2D floating performance pill view (`Compact`, `Card`, `Micro` layouts).

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

use crate::painter::{FontStyle, Painter, Rect, RenderPreference, TextAlign};
use crate::theme::Theme;

pub const PILL_COMPACT_H: f32 = 34.0;
pub const PILL_CARD_H: f32 = 56.0;
pub const PILL_MICRO_H: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillStyle {
    Compact = 0,
    Card = 1,
    Micro = 2,
}

impl PillStyle {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Card,
            2 => Self::Micro,
            _ => Self::Compact,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "极简胶囊",
            Self::Card => "双行卡片",
            Self::Micro => "微标条",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillDisplayConfig {
    pub style: PillStyle,
    pub show_cpu: bool,
    pub show_mem: bool,
    pub show_net: bool,
    pub show_gpu: bool,
    pub show_bars: bool,
    pub dock_to_taskbar: bool,
}

impl Default for PillDisplayConfig {
    fn default() -> Self {
        Self {
            style: PillStyle::Compact,
            show_cpu: true,
            show_mem: true,
            show_net: true,
            show_gpu: true,
            show_bars: true,
            dock_to_taskbar: false,
        }
    }
}

pub fn pill_dimensions(cfg: &PillDisplayConfig, has_gpu_sample: bool) -> (f32, f32) {
    let show_gpu = cfg.show_gpu && has_gpu_sample;
    let style = if cfg.dock_to_taskbar && cfg.style == PillStyle::Card {
        PillStyle::Compact
    } else {
        cfg.style
    };
    match style {
        PillStyle::Compact => {
            let mut w = 24.0;
            let mut segs = 0;
            if cfg.show_cpu {
                w += 64.0;
                segs += 1;
            }
            if cfg.show_mem {
                w += 64.0;
                segs += 1;
            }
            if cfg.show_net {
                w += 108.0;
                segs += 1;
            }
            if show_gpu {
                w += 62.0;
                segs += 1;
            }
            if segs == 0 {
                w += 72.0;
            } else {
                w += (segs - 1) as f32 * 12.0;
            }
            (w.max(120.0), PILL_COMPACT_H)
        }
        PillStyle::Card => {
            let mut top_w: f32 = 24.0;
            if cfg.show_cpu {
                top_w += 84.0;
            }
            if cfg.show_mem {
                top_w += 84.0;
            }
            let mut bot_w: f32 = 24.0;
            if cfg.show_net {
                bot_w += 112.0;
            }
            if show_gpu {
                bot_w += 64.0;
            }
            bot_w += 54.0; // hover clean micro-button space
            (top_w.max(bot_w).max(216.0), PILL_CARD_H)
        }
        PillStyle::Micro => {
            let mut w = 22.0;
            let mut segs = 0;
            if cfg.show_cpu {
                w += 46.0;
                segs += 1;
            }
            if cfg.show_mem {
                w += 46.0;
                segs += 1;
            }
            if cfg.show_net {
                w += 96.0;
                segs += 1;
            }
            if show_gpu {
                w += 46.0;
                segs += 1;
            }
            if segs == 0 {
                w += 64.0;
            } else {
                w += (segs - 1) as f32 * 10.0;
            }
            (w.max(96.0), PILL_MICRO_H)
        }
    }
}

pub fn status_dot_color(theme: &Theme, cpu_pct: f32, mem_pct: f32) -> D2D1_COLOR_F {
    let peak = cpu_pct.max(mem_pct);
    if peak > 90.0 {
        theme.danger
    } else if peak > 75.0 {
        theme.amber
    } else {
        theme.accent
    }
}

#[derive(Clone, Copy)]
pub struct PillMetrics {
    pub cpu_pct: f32,
    pub mem_pct: f32,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub gpu_pct: Option<f32>,
}

pub struct FloatingPillView {
    painter: Painter,
    pub theme: Theme,
    pub width: f32,
    pub height: f32,
    pub hover: Option<(f32, f32)>,
    clean_btn_rect: Option<Rect>,
}

impl FloatingPillView {
    pub fn new(dpi: u32, theme: Theme) -> windows_core::Result<Self> {
        Ok(Self {
            painter: Painter::new(dpi)?,
            theme,
            width: 296.0,
            height: PILL_COMPACT_H,
            hover: None,
            clean_btn_rect: None,
        })
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.painter.set_dpi(dpi);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.painter.resize(width, height);
    }

    pub fn set_render_preference(&mut self, pref: RenderPreference) {
        self.painter.set_render_preference(pref);
    }

    pub fn discard_resources(&mut self) {
        self.painter.discard_resources();
    }

    pub fn hit_test_clean_btn(&self, lx: f32, ly: f32) -> bool {
        self.clean_btn_rect.is_some_and(|r| r.contains(lx, ly))
    }

    pub fn paint(&mut self, hwnd: HWND, cfg: &PillDisplayConfig, metrics: PillMetrics) {
        let PillMetrics {
            cpu_pct,
            mem_pct,
            rx_bps,
            tx_bps,
            gpu_pct,
        } = metrics;
        let t = self.theme;
        if self.painter.begin(hwnd, t.surface).is_err() {
            return;
        }
        let (w, h) = pill_dimensions(cfg, gpu_pct.is_some());
        self.width = w;
        self.height = h;
        self.clean_btn_rect = None;

        let effective_style = if cfg.dock_to_taskbar && cfg.style == PillStyle::Card {
            PillStyle::Compact
        } else {
            cfg.style
        };
        let radius = match effective_style {
            PillStyle::Compact => 10.0,
            PillStyle::Card => 10.0,
            PillStyle::Micro => 7.0,
        };
        let r = Rect::new(0.5, 0.5, w - 1.0, h - 1.0);
        self.painter.fill_rounded_rect(r, radius, t.panel);
        self.painter
            .stroke_rounded_rect(r, radius, 1.0, t.border_strong);

        let dot_color = status_dot_color(&t, cpu_pct, mem_pct);
        let cpu = cpu_pct.round().clamp(0.0, 100.0) as u8;
        let mem = mem_pct.round().clamp(0.0, 100.0) as u8;

        match effective_style {
            PillStyle::Compact => {
                self.painter.fill_circle(12.0, h * 0.5, 3.0, dot_color);
                let mut x = 21.0;
                let mut first = true;
                let draw_sep = |p: &mut Painter, sx: f32| {
                    p.draw_line(sx + 5.5, 9.0, sx + 5.5, h - 9.0, 1.0, t.border_strong);
                };

                if cfg.show_cpu {
                    let lbl = format!("CPU {cpu:>2}%");
                    let bw = 64.0;
                    let text_y = if cfg.show_bars { 4.0 } else { 0.0 };
                    let text_h = if cfg.show_bars { h - 9.0 } else { h };
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(x, text_y, bw, text_h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_1,
                    );
                    if cfg.show_bars {
                        self.draw_mini_bar(x, h - 6.0, bw - 4.0, 2.0, cpu_pct, t.accent);
                    }
                    x += bw;
                    first = false;
                }
                if cfg.show_mem {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let lbl = format!("MEM {mem:>2}%");
                    let bw = 64.0;
                    let text_y = if cfg.show_bars { 4.0 } else { 0.0 };
                    let text_h = if cfg.show_bars { h - 9.0 } else { h };
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(x, text_y, bw, text_h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_1,
                    );
                    if cfg.show_bars {
                        self.draw_mini_bar(x, h - 6.0, bw - 4.0, 2.0, mem_pct, t.accent);
                    }
                    x += bw;
                    first = false;
                }
                if cfg.show_net {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let net = format!(
                        "↓{} ↑{}",
                        format_pill_rate(rx_bps),
                        format_pill_rate(tx_bps)
                    );
                    self.painter.draw_text(
                        &net,
                        Rect::new(x, 0.0, 108.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_2,
                    );
                    x += 108.0;
                    first = false;
                }
                if cfg.show_gpu
                    && let Some(g) = gpu_pct
                {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let gpu = g.round().clamp(0.0, 100.0) as u8;
                    let lbl = format!("GPU {gpu:>2}%");
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(x, 0.0, 62.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_2,
                    );
                }
            }
            PillStyle::Card => {
                self.painter.fill_circle(13.0, 16.0, 3.0, dot_color);
                let mut tx = 22.0;
                if cfg.show_cpu {
                    let lbl = format!("CPU {cpu:>2}%");
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(tx, 5.0, 76.0, 18.0),
                        FontStyle::Mono,
                        TextAlign::Left,
                        t.text_1,
                    );
                    if cfg.show_bars {
                        self.draw_mini_bar(tx, 25.0, 72.0, 2.5, cpu_pct, t.accent);
                    }
                    tx += 84.0;
                }
                if cfg.show_mem {
                    if cfg.show_cpu {
                        self.painter
                            .draw_line(tx - 5.0, 8.0, tx - 5.0, 26.0, 1.0, t.border_strong);
                    }
                    let lbl = format!("MEM {mem:>2}%");
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(tx, 5.0, 76.0, 18.0),
                        FontStyle::Mono,
                        TextAlign::Left,
                        t.text_1,
                    );
                    if cfg.show_bars {
                        self.draw_mini_bar(tx, 25.0, 72.0, 2.5, mem_pct, t.accent);
                    }
                }

                // Bottom row: Net + GPU + hover quick clean micro-button
                let mut bx = 12.0;
                if cfg.show_net {
                    let net = format!(
                        "↓{} ↑{}",
                        format_pill_rate(rx_bps),
                        format_pill_rate(tx_bps)
                    );
                    self.painter.draw_text(
                        &net,
                        Rect::new(bx, 33.0, 112.0, 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_2,
                    );
                    bx += 114.0;
                }
                if cfg.show_gpu
                    && let Some(g) = gpu_pct
                {
                    let gpu = g.round().clamp(0.0, 100.0) as u8;
                    let lbl = format!("GPU {gpu:>2}%");
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(bx, 33.0, 56.0, 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_3,
                    );
                }

                let btn_r = Rect::new(w - 48.0, 31.0, 40.0, 19.0);
                self.clean_btn_rect = Some(btn_r);
                if let Some((hx, hy)) = self.hover {
                    let btn_hover = btn_r.contains(hx, hy);
                    self.painter.fill_rounded_rect(
                        btn_r,
                        5.0,
                        if btn_hover { t.accent } else { t.subtle },
                    );
                    if !btn_hover {
                        self.painter
                            .stroke_rounded_rect(btn_r, 5.0, 1.0, t.border_strong);
                    }
                    self.painter.draw_text(
                        "清理",
                        btn_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        if btn_hover { t.accent_inv } else { t.text_2 },
                    );
                }
            }
            PillStyle::Micro => {
                self.painter.fill_circle(10.0, h * 0.5, 2.5, dot_color);
                let mut x = 18.0;
                let mut first = true;
                let draw_sep = |p: &mut Painter, sx: f32| {
                    p.draw_line(sx + 4.5, 6.0, sx + 4.5, h - 6.0, 1.0, t.border_strong);
                };
                if cfg.show_cpu {
                    let lbl = format!("C {cpu:>2}%");
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(x, 0.0, 46.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_1,
                    );
                    x += 46.0;
                    first = false;
                }
                if cfg.show_mem {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let lbl = format!("M {mem:>2}%");
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(x, 0.0, 46.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_1,
                    );
                    x += 46.0;
                    first = false;
                }
                if cfg.show_net {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let net = format!(
                        "↓{} ↑{}",
                        format_pill_rate(rx_bps),
                        format_pill_rate(tx_bps)
                    );
                    self.painter.draw_text(
                        &net,
                        Rect::new(x, 0.0, 96.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_2,
                    );
                    x += 96.0;
                    first = false;
                }
                if cfg.show_gpu
                    && let Some(g) = gpu_pct
                {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let gpu = g.round().clamp(0.0, 100.0) as u8;
                    let lbl = format!("G {gpu:>2}%");
                    self.painter.draw_text(
                        &lbl,
                        Rect::new(x, 0.0, 46.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_3,
                    );
                }
            }
        }

        self.painter.end();
    }

    fn draw_mini_bar(&mut self, x: f32, y: f32, w: f32, h: f32, pct: f32, color: D2D1_COLOR_F) {
        let t = self.theme;
        self.painter
            .fill_rounded_rect(Rect::new(x, y, w, h), h * 0.5, t.track);
        let fill_w = (w * (pct.clamp(0.0, 100.0) / 100.0)).max(if pct > 0.0 { 2.0 } else { 0.0 });
        if fill_w > 0.0 {
            let bar_color = if pct > 90.0 {
                t.danger
            } else if pct > 75.0 {
                t.amber
            } else {
                color
            };
            self.painter
                .fill_rounded_rect(Rect::new(x, y, fill_w, h), h * 0.5, bar_color);
        }
    }
}

pub fn format_pill_rate(bps: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    let b = bps as f64;
    if b >= MB {
        format!("{:.1}M", b / MB)
    } else if b >= KB {
        format!("{:.0}K", b / KB)
    } else {
        format!("{bps}B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_dimensions_vary_across_styles_and_gpu() {
        let mut cfg = PillDisplayConfig::default();
        let (cw, ch) = pill_dimensions(&cfg, false);
        assert_eq!(ch, PILL_COMPACT_H);
        let (cw_gpu, _) = pill_dimensions(&cfg, true);
        assert!(cw_gpu > cw);

        cfg.style = PillStyle::Card;
        let (_, card_h) = pill_dimensions(&cfg, true);
        assert_eq!(card_h, PILL_CARD_H);

        cfg.style = PillStyle::Micro;
        let (_, micro_h) = pill_dimensions(&cfg, false);
        assert_eq!(micro_h, PILL_MICRO_H);
    }

    #[test]
    fn status_dot_color_follows_usage_thresholds() {
        let t = Theme::light();
        let normal = status_dot_color(&t, 20.0, 50.0);
        assert_eq!(normal.r, t.accent.r);
        let warn = status_dot_color(&t, 76.0, 50.0);
        assert_eq!(warn.r, t.amber.r);
        let crit = status_dot_color(&t, 40.0, 91.0);
        assert_eq!(crit.r, t.danger.r);
    }
}
