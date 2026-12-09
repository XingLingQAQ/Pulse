//! Direct2D floating performance pill view (`Compact`, `Card`, `Micro` layouts).

use std::fmt;
use velt_core::Fixed;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

use crate::painter::{FontStyle, Painter, Rect, RenderPreference, TextAlign};
use crate::theme::{MetricKind, Theme};

pub const PILL_COMPACT_H: f32 = 38.0;
pub const PILL_CARD_H: f32 = 104.0;
pub const PILL_MICRO_H: f32 = 26.0;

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
            Self::Compact => "紧凑胶囊",
            Self::Card => "双行卡片",
            Self::Micro => "微标条",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillDisplayConfig {
    pub style: PillStyle,
    pub byte_unit: velt_core::ByteUnit,
    pub show_cpu: bool,
    pub show_mem: bool,
    pub show_net: bool,
    pub show_gpu: bool,
    pub show_bars: bool,
    pub dock_to_taskbar: bool,
    pub vertical: bool,
}

impl Default for PillDisplayConfig {
    fn default() -> Self {
        Self {
            style: PillStyle::Compact,
            byte_unit: velt_core::ByteUnit::Legacy,
            show_cpu: true,
            show_mem: true,
            show_net: true,
            show_gpu: true,
            show_bars: true,
            dock_to_taskbar: false,
            vertical: false,
        }
    }
}

pub fn pill_dimensions(cfg: &PillDisplayConfig, has_gpu_sample: bool) -> (f32, f32) {
    let show_gpu = cfg.show_gpu && has_gpu_sample;
    if cfg.vertical {
        let mut h = 18.0;
        let mut segs = 0;
        if cfg.show_cpu {
            h += 28.0;
            segs += 1;
        }
        if cfg.show_mem {
            h += 28.0;
            segs += 1;
        }
        if cfg.show_net {
            h += 32.0;
            segs += 1;
        }
        if show_gpu {
            h += 26.0;
            segs += 1;
        }
        if segs == 0 {
            h += 28.0;
        } else {
            h += (segs - 1) as f32 * 6.0 + 6.0;
        }
        return (54.0, h.max(48.0));
    }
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
            let w: f32 = 276.0;
            (w, PILL_CARD_H)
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

/// Splits a docked pill configuration into left (CPU/MEM) and right (NET/GPU) compact configs
/// when both sides have at least one enabled metric.
pub fn split_pill_configs(
    cfg: &PillDisplayConfig,
    has_gpu_sample: bool,
) -> Option<(PillDisplayConfig, PillDisplayConfig)> {
    if cfg.vertical {
        return None;
    }
    let has_left = cfg.show_cpu || cfg.show_mem;
    let has_right = cfg.show_net || (cfg.show_gpu && has_gpu_sample);
    if !has_left || !has_right {
        return None;
    }
    let style = if cfg.style == PillStyle::Card {
        PillStyle::Compact
    } else {
        cfg.style
    };
    let left = PillDisplayConfig {
        style,
        byte_unit: cfg.byte_unit,
        show_cpu: cfg.show_cpu,
        show_mem: cfg.show_mem,
        show_net: false,
        show_gpu: false,
        show_bars: cfg.show_bars,
        dock_to_taskbar: true,
        vertical: false,
    };
    let right = PillDisplayConfig {
        style,
        byte_unit: cfg.byte_unit,
        show_cpu: false,
        show_mem: false,
        show_net: cfg.show_net,
        show_gpu: cfg.show_gpu,
        show_bars: cfg.show_bars,
        dock_to_taskbar: true,
        vertical: false,
    };
    Some((left, right))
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
    pub cpu_spark: [f32; 16],
}

pub struct FloatingPillView {
    painter: Painter,
    pub theme: Theme,
    pub width: f32,
    pub height: f32,
    pub hover: Option<(f32, f32)>,
    clean_btn_rect: Option<Rect>,
    anim_cpu: f32,
    anim_mem: f32,
    anim_init: bool,
    pulse_phase: f32,
    text_buf: String,
    dpi: u32,
}

impl FloatingPillView {
    pub fn new(dpi: u32, theme: Theme) -> windows_core::Result<Self> {
        Ok(Self {
            painter: Painter::new(dpi, 100)?,
            theme,
            width: 296.0,
            height: PILL_COMPACT_H,
            hover: None,
            clean_btn_rect: None,
            anim_cpu: 0.0,
            anim_mem: 0.0,
            anim_init: false,
            pulse_phase: 0.0,
            text_buf: String::with_capacity(96),
            dpi: dpi.max(96),
        })
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        let dpi = dpi.max(96);
        if self.dpi == dpi {
            return;
        }
        self.dpi = dpi;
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
            cpu_spark,
        } = metrics;
        if !self.anim_init {
            self.anim_cpu = cpu_pct;
            self.anim_mem = mem_pct;
            self.anim_init = true;
        } else {
            self.anim_cpu += (cpu_pct - self.anim_cpu) * 0.35;
            self.anim_mem += (mem_pct - self.anim_mem) * 0.35;
        }
        self.pulse_phase = (self.pulse_phase + 0.22) % std::f32::consts::TAU;
        let disp_cpu = self.anim_cpu.clamp(0.0, 100.0);
        let disp_mem = self.anim_mem.clamp(0.0, 100.0);
        let t = self.theme;
        if self.painter.begin(hwnd, t.panel).is_err() {
            return;
        }
        let ideal = pill_dimensions(cfg, gpu_pct.is_some());
        let (w, h) = self.painter.viewport_dip();
        self.width = w;
        self.height = h;
        self.clean_btn_rect = None;

        let effective_style = if cfg.dock_to_taskbar && cfg.style == PillStyle::Card {
            PillStyle::Compact
        } else {
            cfg.style
        };
        let radius = if cfg.vertical {
            10.0
        } else {
            match effective_style {
                PillStyle::Compact => h * 0.5,
                PillStyle::Card => 13.0,
                PillStyle::Micro => 7.0,
            }
        };
        let r = Rect::new(0.5, 0.5, w - 1.0, h - 1.0);
        self.painter.fill_rounded_rect(r, radius, &t.panel);
        self.painter
            .stroke_rounded_rect(r, radius, 1.0, &t.border_strong);

        let dot_color = status_dot_color(&t, cpu_pct, mem_pct);
        let pulse_wave = 0.5 + 0.5 * self.pulse_phase.sin();
        let dot_halo = D2D1_COLOR_F {
            r: dot_color.r,
            g: dot_color.g,
            b: dot_color.b,
            a: 0.16 + 0.18 * pulse_wave,
        };
        let halo_r = 4.8 + 1.6 * pulse_wave;
        let cpu_col = t.metric_color(MetricKind::Cpu);
        let mem_col = t.metric_color(MetricKind::Memory);
        let gpu_col = t.metric_color(MetricKind::Gpu);
        let cpu = disp_cpu.round().clamp(0.0, 100.0) as u8;
        let mem = disp_mem.round().clamp(0.0, 100.0) as u8;

        if w + 0.5 < ideal.0 || h + 0.5 < ideal.1 {
            self.paint_constrained(cfg, metrics, cpu, mem);
            self.painter.end();
            return;
        }

        if cfg.vertical {
            self.painter.fill_circle(w * 0.5, 10.0, halo_r, &dot_halo);
            self.painter.fill_circle(w * 0.5, 10.0, 2.6, &dot_color);
            let mut y = 18.0;
            let mut first = true;
            let draw_hsep = |p: &mut Painter, sy: f32| {
                p.draw_line(7.0, sy + 2.5, w - 7.0, sy + 2.5, 1.0, &t.border_strong);
            };
            if cfg.show_cpu {
                self.painter.draw_text(
                    "CPU",
                    Rect::new(4.0, y, w - 8.0, 11.0),
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
                let val = crate::format_text(&mut self.text_buf, format_args!("{cpu:>2}%"));
                self.painter.draw_text(
                    val,
                    Rect::new(4.0, y + 10.0, w - 8.0, 13.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_1,
                );
                if cfg.show_bars {
                    self.draw_mini_bar(7.0, y + 24.5, w - 14.0, 2.0, disp_cpu, cpu_col);
                }
                y += 28.0;
                first = false;
            }
            if cfg.show_mem {
                if !first {
                    draw_hsep(&mut self.painter, y);
                    y += 6.0;
                }
                self.painter.draw_text(
                    "MEM",
                    Rect::new(4.0, y, w - 8.0, 11.0),
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
                let val = crate::format_text(&mut self.text_buf, format_args!("{mem:>2}%"));
                self.painter.draw_text(
                    val,
                    Rect::new(4.0, y + 10.0, w - 8.0, 13.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_1,
                );
                if cfg.show_bars {
                    self.draw_mini_bar(7.0, y + 24.5, w - 14.0, 2.0, disp_mem, mem_col);
                }
                y += 28.0;
                first = false;
            }
            if cfg.show_net {
                if !first {
                    draw_hsep(&mut self.painter, y);
                    y += 6.0;
                }
                self.painter.draw_text(
                    crate::format_text(
                        &mut self.text_buf,
                        format_args!("↓{}", PillRate(rx_bps, cfg.byte_unit)),
                    ),
                    Rect::new(2.0, y + 1.0, w - 4.0, 14.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_2,
                );
                self.painter.draw_text(
                    crate::format_text(
                        &mut self.text_buf,
                        format_args!("↑{}", PillRate(tx_bps, cfg.byte_unit)),
                    ),
                    Rect::new(2.0, y + 15.0, w - 4.0, 14.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_2,
                );
                y += 32.0;
                first = false;
            }
            if cfg.show_gpu
                && let Some(g) = gpu_pct
            {
                if !first {
                    draw_hsep(&mut self.painter, y);
                    y += 6.0;
                }
                let gpu = g.round().clamp(0.0, 100.0) as u8;
                self.painter.draw_text(
                    "GPU",
                    Rect::new(4.0, y, w - 8.0, 11.0),
                    FontStyle::Small,
                    TextAlign::Center,
                    &gpu_col,
                );
                let val = crate::format_text(&mut self.text_buf, format_args!("{gpu:>2}%"));
                self.painter.draw_text(
                    val,
                    Rect::new(4.0, y + 10.0, w - 8.0, 13.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_2,
                );
            }
            self.painter.end();
            return;
        }

        match effective_style {
            PillStyle::Compact => {
                self.painter.fill_circle(14.0, h * 0.5, halo_r, &dot_halo);
                self.painter.fill_circle(14.0, h * 0.5, 3.0, &dot_color);
                let mut x = 24.0;
                let mut first = true;
                let draw_sep = |p: &mut Painter, sx: f32| {
                    p.draw_line(sx + 5.5, 10.0, sx + 5.5, h - 10.0, 1.0, &t.border_strong);
                };

                if cfg.show_cpu {
                    let lbl = crate::format_text(&mut self.text_buf, format_args!("CPU {cpu:>2}%"));
                    let bw = 64.0;
                    let text_y = if cfg.show_bars { 5.0 } else { 0.0 };
                    let text_h = if cfg.show_bars { h - 11.0 } else { h };
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x, text_y, bw, text_h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_1,
                    );
                    if cfg.show_bars {
                        self.draw_mini_bar(x, h - 7.5, bw - 4.0, 2.5, disp_cpu, cpu_col);
                    }
                    x += bw;
                    first = false;
                }
                if cfg.show_mem {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let lbl = crate::format_text(&mut self.text_buf, format_args!("MEM {mem:>2}%"));
                    let bw = 64.0;
                    let text_y = if cfg.show_bars { 5.0 } else { 0.0 };
                    let text_h = if cfg.show_bars { h - 11.0 } else { h };
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x, text_y, bw, text_h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_1,
                    );
                    if cfg.show_bars {
                        self.draw_mini_bar(x, h - 7.5, bw - 4.0, 2.5, disp_mem, mem_col);
                    }
                    x += bw;
                    first = false;
                }
                if cfg.show_net {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let net = crate::format_text(
                        &mut self.text_buf,
                        format_args!(
                            "↓{} ↑{}",
                            PillRate(rx_bps, cfg.byte_unit),
                            PillRate(tx_bps, cfg.byte_unit)
                        ),
                    );
                    self.painter.draw_text(
                        net,
                        Rect::new(x, 0.0, 108.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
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
                    self.painter.fill_circle(x + 3.0, h * 0.5, 2.5, &gpu_col);
                    let lbl = crate::format_text(&mut self.text_buf, format_args!("GPU {gpu:>2}%"));
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x + 9.0, 0.0, 56.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
                    );
                }
            }
            PillStyle::Card => {
                // Header: 6-dot drag grip + status beacon + Velt label + clean micro-button
                for row_i in 0..3 {
                    for col_i in 0..2 {
                        self.painter.fill_circle(
                            12.0 + col_i as f32 * 3.8,
                            11.5 + row_i as f32 * 3.8,
                            1.1,
                            &t.text_3,
                        );
                    }
                }
                self.painter.fill_circle(25.0, 15.5, halo_r, &dot_halo);
                self.painter.fill_circle(25.0, 15.5, 2.8, &dot_color);
                self.painter.draw_text(
                    "Velt",
                    Rect::new(34.0, 6.0, 56.0, 19.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.painter.draw_text(
                    "LIVE",
                    Rect::new(76.0, 7.0, 38.0, 17.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_3,
                );

                let btn_r = Rect::new(w - 58.0, 6.5, 48.0, 19.0);
                self.clean_btn_rect = Some(btn_r);
                let btn_hover = self.hover.is_some_and(|(hx, hy)| btn_r.contains(hx, hy));
                self.painter.fill_rounded_rect(
                    btn_r,
                    5.5,
                    &if btn_hover { t.accent } else { t.surface },
                );
                if !btn_hover {
                    self.painter
                        .stroke_rounded_rect(btn_r, 5.5, 1.0, &t.border_strong);
                }
                self.painter.draw_text(
                    "✦ 清理",
                    btn_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &if btn_hover { t.accent_inv } else { t.text_2 },
                );

                // Middle dual precision gauge pods: CPU (left) & MEM (right)
                let pod_y = 31.0;
                let pod_h = 46.0;
                let pod_w = (w - 20.0 - 8.0) * 0.5;
                let cpu_pod = Rect::new(10.0, pod_y, pod_w, pod_h);
                let mem_pod = Rect::new(10.0 + pod_w + 8.0, pod_y, pod_w, pod_h);

                for pod in [cpu_pod, mem_pod] {
                    self.painter.fill_rounded_rect(pod, 8.0, &t.subtle);
                    self.painter.stroke_rounded_rect(pod, 8.0, 1.0, &t.border);
                }

                // CPU pod with live sparkline
                self.painter.draw_text(
                    "CPU",
                    Rect::new(cpu_pod.x + 9.0, cpu_pod.y + 4.0, 44.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    crate::format_text(&mut self.text_buf, format_args!("{cpu}%")),
                    Rect::new(cpu_pod.x + 9.0, cpu_pod.y + 15.0, 56.0, 20.0),
                    FontStyle::Mono,
                    TextAlign::Left,
                    &t.text_1,
                );
                if cfg.show_bars {
                    let spark_r = Rect::new(
                        cpu_pod.x + 9.0,
                        cpu_pod.y + pod_h - 12.0,
                        cpu_pod.w - 18.0,
                        8.0,
                    );
                    self.painter
                        .draw_sparkline(spark_r, &cpu_spark, 100.0, 1.4, cpu_col);
                }

                // MEM pod with precision radial ring + 10-segment bar
                self.painter.draw_text(
                    "MEMORY",
                    Rect::new(mem_pod.x + 9.0, mem_pod.y + 4.0, 64.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    crate::format_text(&mut self.text_buf, format_args!("{mem}%")),
                    Rect::new(mem_pod.x + 9.0, mem_pod.y + 15.0, 56.0, 20.0),
                    FontStyle::Mono,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.painter.draw_ring_progress(
                    mem_pod.x + mem_pod.w - 18.0,
                    mem_pod.y + 20.0,
                    9.5,
                    2.4,
                    disp_mem,
                    t.track,
                    mem_col,
                );
                if cfg.show_bars {
                    let filled = ((mem as f32 / 10.0).round() as usize).clamp(0, 10);
                    let seg_area_w = mem_pod.w - 18.0;
                    let seg_gap = 2.0;
                    let seg_w = (seg_area_w - 9.0 * seg_gap) / 10.0;
                    let seg_y = mem_pod.y + pod_h - 9.0;
                    for i in 0..10 {
                        let sr = Rect::new(
                            mem_pod.x + 9.0 + i as f32 * (seg_w + seg_gap),
                            seg_y,
                            seg_w,
                            4.0,
                        );
                        self.painter.fill_rounded_rect(
                            sr,
                            1.5,
                            &if i < filled { mem_col } else { t.track },
                        );
                    }
                }

                // Footer strip: Net + restrained GPU chip with 5px dot
                let foot_y = pod_y + pod_h + 6.0;
                self.painter
                    .draw_line(10.0, foot_y, w - 10.0, foot_y, 1.0, &t.border);
                if cfg.show_net {
                    let net = crate::format_text(
                        &mut self.text_buf,
                        format_args!(
                            "↓{}  ↑{}",
                            PillRate(rx_bps, cfg.byte_unit),
                            PillRate(tx_bps, cfg.byte_unit)
                        ),
                    );
                    self.painter.draw_text(
                        net,
                        Rect::new(10.0, foot_y + 3.0, 150.0, 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
                    );
                }
                if cfg.show_gpu
                    && let Some(g) = gpu_pct
                {
                    let gpu = g.round().clamp(0.0, 100.0) as u8;
                    let chip_r = Rect::new(w - 72.0, foot_y + 3.0, 62.0, 16.0);
                    self.painter.fill_rounded_rect(chip_r, 4.5, &t.subtle);
                    self.painter
                        .fill_circle(chip_r.x + 7.5, chip_r.y + 8.0, 2.3, &gpu_col);
                    self.painter.draw_text(
                        crate::format_text(&mut self.text_buf, format_args!("GPU {gpu:>2}%")),
                        Rect::new(chip_r.x + 13.0, chip_r.y, chip_r.w - 15.0, chip_r.h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
                    );
                }
            }
            PillStyle::Micro => {
                self.painter.fill_circle(10.0, h * 0.5, 2.5, &dot_color);
                let mut x = 18.0;
                let mut first = true;
                let draw_sep = |p: &mut Painter, sx: f32| {
                    p.draw_line(sx + 4.5, 6.0, sx + 4.5, h - 6.0, 1.0, &t.border_strong);
                };
                if cfg.show_cpu {
                    let lbl = crate::format_text(&mut self.text_buf, format_args!("C {cpu:>2}%"));
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x, 0.0, 46.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_1,
                    );
                    x += 46.0;
                    first = false;
                }
                if cfg.show_mem {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let lbl = crate::format_text(&mut self.text_buf, format_args!("M {mem:>2}%"));
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x, 0.0, 46.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_1,
                    );
                    x += 46.0;
                    first = false;
                }
                if cfg.show_net {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let net = crate::format_text(
                        &mut self.text_buf,
                        format_args!(
                            "↓{} ↑{}",
                            PillRate(rx_bps, cfg.byte_unit),
                            PillRate(tx_bps, cfg.byte_unit)
                        ),
                    );
                    self.painter.draw_text(
                        net,
                        Rect::new(x, 0.0, 96.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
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
                    let lbl = crate::format_text(&mut self.text_buf, format_args!("G {gpu:>2}%"));
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x, 0.0, 46.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_3,
                    );
                }
                if cfg.show_bars {
                    let fill_w = ((w - 8.0) * (disp_cpu / 100.0)).max(2.0);
                    self.painter.fill_rounded_rect(
                        Rect::new(4.0, h - 2.5, fill_w, 2.0),
                        1.0,
                        &cpu_col,
                    );
                }
            }
        }

        self.painter.end();
    }

    fn paint_constrained(
        &mut self,
        cfg: &PillDisplayConfig,
        metrics: PillMetrics,
        cpu: u8,
        mem: u8,
    ) {
        let enabled = [
            cfg.show_cpu,
            cfg.show_mem,
            cfg.show_net,
            cfg.show_gpu && metrics.gpu_pct.is_some(),
        ];
        let count = enabled.into_iter().filter(|&on| on).count();
        if count == 0 {
            return;
        }
        let rows = if cfg.vertical {
            count
        } else if self.height >= 32.0 {
            2.min(count)
        } else {
            1
        };
        let cols = count.div_ceil(rows);
        let content = Rect::new(
            3.0,
            2.0,
            (self.width - 6.0).max(0.0),
            (self.height - 4.0).max(0.0),
        );
        let cell_w = content.w / cols as f32;
        let cell_h = content.h / rows as f32;
        let mut index = 0;
        for (metric, on) in enabled.into_iter().enumerate() {
            if !on {
                continue;
            }
            let text = match metric {
                0 => crate::format_text(&mut self.text_buf, format_args!("C {cpu}%")),
                1 => crate::format_text(&mut self.text_buf, format_args!("M {mem}%")),
                2 => crate::format_text(
                    &mut self.text_buf,
                    format_args!(
                        "↓{} ↑{}",
                        PillRate(metrics.rx_bps, cfg.byte_unit),
                        PillRate(metrics.tx_bps, cfg.byte_unit)
                    ),
                ),
                _ => crate::format_text(
                    &mut self.text_buf,
                    format_args!(
                        "G {:.0}%",
                        Fixed::new(metrics.gpu_pct.unwrap_or(0.0).clamp(0.0, 100.0))
                    ),
                ),
            };
            let cell = Rect::new(
                content.x + (index % cols) as f32 * cell_w,
                content.y + (index / cols) as f32 * cell_h,
                cell_w,
                cell_h,
            );
            self.painter.draw_fitted_text(text, cell, self.theme.text_1);
            index += 1;
        }
    }

    fn draw_mini_bar(&mut self, x: f32, y: f32, w: f32, h: f32, pct: f32, color: D2D1_COLOR_F) {
        let t = self.theme;
        self.painter
            .fill_rounded_rect(Rect::new(x, y, w, h), h * 0.5, &t.track);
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
                .fill_rounded_rect(Rect::new(x, y, fill_w, h), h * 0.5, &bar_color);
        }
    }
}

struct PillRate(u64, velt_core::ByteUnit);

impl fmt::Display for PillRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kb = self.1.base();
        let mb = kb * kb;
        let (k, m) = if self.1 == velt_core::ByteUnit::BinaryIec {
            ("Ki", "Mi")
        } else {
            ("K", "M")
        };
        let b = self.0 as f64;
        if b >= mb {
            write!(f, "{:.1}{m}", Fixed::new(b / mb))
        } else if b >= kb {
            write!(f, "{:.0}{k}", Fixed::new(b / kb))
        } else {
            write!(f, "{}B", self.0)
        }
    }
}

pub fn format_pill_rate(bps: u64) -> String {
    PillRate(bps, velt_core::ByteUnit::Legacy).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_rates_and_split_configs_follow_byte_unit_setting() {
        use velt_core::ByteUnit;
        assert_eq!(
            PillRate(1_048_576, ByteUnit::BinaryIec).to_string(),
            "1.0Mi"
        );
        assert_eq!(PillRate(1_000_000, ByteUnit::DecimalSi).to_string(), "1.0M");
        assert_eq!(PillRate(1024, ByteUnit::BinaryIec).to_string(), "1Ki");
        assert_eq!(PillRate(1000, ByteUnit::DecimalSi).to_string(), "1K");
        assert_eq!(PillRate(512, ByteUnit::Legacy).to_string(), "512B");
        let cfg = PillDisplayConfig {
            byte_unit: ByteUnit::DecimalSi,
            dock_to_taskbar: true,
            ..Default::default()
        };
        let (left, right) = split_pill_configs(&cfg, true).unwrap();
        assert_eq!(left.byte_unit, cfg.byte_unit);
        assert_eq!(right.byte_unit, cfg.byte_unit);
    }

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

    #[test]
    fn split_pill_configs_partitions_metrics_when_both_sides_active() {
        let cfg = PillDisplayConfig {
            dock_to_taskbar: true,
            style: PillStyle::Card,
            ..PillDisplayConfig::default()
        };
        let (left, right) = split_pill_configs(&cfg, true).expect("should split");
        assert_eq!(left.style, PillStyle::Compact);
        assert!(left.show_cpu && left.show_mem && !left.show_net && !left.show_gpu);
        assert!(!right.show_cpu && !right.show_mem && right.show_net && right.show_gpu);
        let (lw, _) = pill_dimensions(&left, true);
        let (rw, _) = pill_dimensions(&right, true);
        let (fw, _) = pill_dimensions(&cfg, true);
        assert!(lw < fw && rw < fw);

        let only_left = PillDisplayConfig {
            show_net: false,
            show_gpu: false,
            ..cfg
        };
        assert!(split_pill_configs(&only_left, true).is_none());
    }

    #[test]
    fn vertical_pill_dimensions_are_narrow_and_disable_split() {
        let cfg = PillDisplayConfig {
            dock_to_taskbar: true,
            vertical: true,
            ..PillDisplayConfig::default()
        };
        let (vw, vh) = pill_dimensions(&cfg, true);
        assert_eq!(vw, 54.0);
        assert!(vh > vw);
        assert!(split_pill_configs(&cfg, true).is_none());
    }
}
