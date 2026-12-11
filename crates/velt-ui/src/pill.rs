//! Direct2D floating performance window (`Compact`, `Card`, `Micro`) and borderless dual-row taskbar view.

use std::fmt;
use velt_core::{
    Fixed, METRIC_CPU, METRIC_DISK, METRIC_GPU, METRIC_MEM, METRIC_NET, MonitorMetrics,
};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

use crate::painter::{FontStyle, Painter, Rect, RenderPreference, TextAlign};
use crate::theme::{MetricKind, Theme};

pub const PILL_COMPACT_H: f32 = 38.0;
pub const PILL_CARD_H: f32 = 104.0;
pub const PILL_MICRO_H: f32 = 26.0;
pub const TASKBAR_BAND_H: f32 = 36.0;

const TASKBAR_PAIR_COL_W: f32 = 64.0;
const TASKBAR_NET_COL_W: f32 = 68.0;
const TASKBAR_COL_GAP: f32 = 8.0;
const TASKBAR_PAD_X: f32 = 6.0;

#[inline(never)]
fn fmt_pill_pct<'a>(buf: &'a mut String, prefix: &str, val: u8, pad2: bool) -> &'a str {
    buf.clear();
    buf.push_str(prefix);
    if val >= 100 {
        buf.push((b'0' + val / 100) as char);
        buf.push((b'0' + (val / 10) % 10) as char);
        buf.push((b'0' + val % 10) as char);
    } else if val >= 10 {
        buf.push((b'0' + val / 10) as char);
        buf.push((b'0' + val % 10) as char);
    } else {
        if pad2 {
            buf.push(' ');
        }
        buf.push((b'0' + val) as char);
    }
    buf.push('%');
    buf
}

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
    pub metrics: MonitorMetrics,
    pub show_bars: bool,
}

impl Default for PillDisplayConfig {
    fn default() -> Self {
        Self {
            style: PillStyle::Compact,
            byte_unit: velt_core::ByteUnit::Legacy,
            metrics: MonitorMetrics::DEFAULT_FLOATING,
            show_bars: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskbarDisplayConfig {
    pub byte_unit: velt_core::ByteUnit,
    pub metrics: MonitorMetrics,
    pub vertical: bool,
    pub dark_taskbar: bool,
}

impl Default for TaskbarDisplayConfig {
    fn default() -> Self {
        Self {
            byte_unit: velt_core::ByteUnit::Legacy,
            metrics: MonitorMetrics::DEFAULT_TASKBAR,
            vertical: false,
            dark_taskbar: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarColumn {
    Pair(u8, Option<u8>),
    Net,
}

impl TaskbarColumn {
    pub const fn width(self) -> f32 {
        match self {
            Self::Pair(_, _) => TASKBAR_PAIR_COL_W,
            Self::Net => TASKBAR_NET_COL_W,
        }
    }
}

/// Packs enabled metrics into compact dual-row columns without heap allocation.
pub fn taskbar_columns(
    metrics: MonitorMetrics,
    has_gpu_sample: bool,
    has_disk_sample: bool,
) -> ([Option<TaskbarColumn>; 3], usize) {
    let mut scalars = [0u8; 4];
    let mut sc = 0usize;
    if metrics.has(METRIC_CPU) {
        scalars[sc] = METRIC_CPU;
        sc += 1;
    }
    if metrics.has(METRIC_MEM) {
        scalars[sc] = METRIC_MEM;
        sc += 1;
    }
    if metrics.has(METRIC_GPU) && has_gpu_sample {
        scalars[sc] = METRIC_GPU;
        sc += 1;
    }
    if metrics.has(METRIC_DISK) && has_disk_sample {
        scalars[sc] = METRIC_DISK;
        sc += 1;
    }

    let mut cols = [None; 3];
    let mut count = 0usize;
    let mut i = 0usize;
    while i < sc {
        let second = (i + 1 < sc).then(|| scalars[i + 1]);
        cols[count] = Some(TaskbarColumn::Pair(scalars[i], second));
        count += 1;
        i += 2;
    }
    if metrics.has(METRIC_NET) {
        cols[count] = Some(TaskbarColumn::Net);
        count += 1;
    }
    (cols, count)
}

pub fn taskbar_dimensions(
    cfg: &TaskbarDisplayConfig,
    has_gpu_sample: bool,
    has_disk_sample: bool,
) -> (f32, f32) {
    if cfg.vertical {
        let mut h = 8.0;
        let mut segs = 0;
        for (bit, avail, seg_h) in [
            (METRIC_CPU, true, 24.0),
            (METRIC_MEM, true, 24.0),
            (METRIC_NET, true, 30.0),
            (METRIC_GPU, has_gpu_sample, 24.0),
            (METRIC_DISK, has_disk_sample, 24.0),
        ] {
            if cfg.metrics.has(bit) && avail {
                h += seg_h;
                segs += 1;
            }
        }
        if segs == 0 {
            h += 24.0;
        } else {
            h += (segs - 1) as f32 * 4.0;
        }
        return (54.0, h.max(48.0));
    }

    let (cols, count) = taskbar_columns(cfg.metrics, has_gpu_sample, has_disk_sample);
    if count == 0 {
        return (48.0, TASKBAR_BAND_H);
    }
    let mut w = TASKBAR_PAD_X * 2.0 + (count - 1) as f32 * TASKBAR_COL_GAP;
    for col in cols.into_iter().take(count).flatten() {
        w += col.width();
    }
    (w, TASKBAR_BAND_H)
}

pub fn pill_dimensions(
    cfg: &PillDisplayConfig,
    has_gpu_sample: bool,
    has_disk_sample: bool,
) -> (f32, f32) {
    let show_gpu = cfg.metrics.has(METRIC_GPU) && has_gpu_sample;
    let show_disk = cfg.metrics.has(METRIC_DISK) && has_disk_sample;
    match cfg.style {
        PillStyle::Compact => {
            let mut w = 24.0;
            let mut segs = 0;
            for (on, seg_w) in [
                (cfg.metrics.has(METRIC_CPU), 64.0),
                (cfg.metrics.has(METRIC_MEM), 64.0),
                (cfg.metrics.has(METRIC_NET), 108.0),
                (show_gpu, 62.0),
                (show_disk, 62.0),
            ] {
                if on {
                    w += seg_w;
                    segs += 1;
                }
            }
            if segs == 0 {
                w += 72.0;
            } else {
                w += (segs - 1) as f32 * 12.0;
            }
            (w.max(120.0), PILL_COMPACT_H)
        }
        PillStyle::Card => (276.0, PILL_CARD_H),
        PillStyle::Micro => {
            let mut w = 22.0;
            let mut segs = 0;
            for (on, seg_w) in [
                (cfg.metrics.has(METRIC_CPU), 46.0),
                (cfg.metrics.has(METRIC_MEM), 46.0),
                (cfg.metrics.has(METRIC_NET), 96.0),
                (show_gpu, 46.0),
                (show_disk, 46.0),
            ] {
                if on {
                    w += seg_w;
                    segs += 1;
                }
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
    crate::components::widgets::threshold_metric_color(theme, cpu_pct.max(mem_pct), theme.accent)
}

#[derive(Clone, Copy)]
pub struct PillMetrics {
    pub cpu_pct: f32,
    pub mem_pct: f32,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub gpu_pct: Option<f32>,
    pub disk_pct: Option<f32>,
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

    fn smooth_metrics(&mut self, cpu_pct: f32, mem_pct: f32) -> (f32, f32, u8, u8) {
        if !self.anim_init {
            self.anim_cpu = cpu_pct;
            self.anim_mem = mem_pct;
            self.anim_init = true;
        } else {
            self.anim_cpu += (cpu_pct - self.anim_cpu) * 0.35;
            self.anim_mem += (mem_pct - self.anim_mem) * 0.35;
        }
        let disp_cpu = self.anim_cpu.clamp(0.0, 100.0);
        let disp_mem = self.anim_mem.clamp(0.0, 100.0);
        let cpu = disp_cpu.round().clamp(0.0, 100.0) as u8;
        let mem = disp_mem.round().clamp(0.0, 100.0) as u8;
        (disp_cpu, disp_mem, cpu, mem)
    }

    pub fn paint(&mut self, hwnd: HWND, cfg: &PillDisplayConfig, metrics: PillMetrics) {
        let PillMetrics {
            cpu_pct,
            mem_pct,
            rx_bps,
            tx_bps,
            gpu_pct,
            disk_pct,
            cpu_spark,
        } = metrics;
        let (disp_cpu, disp_mem, cpu, mem) = self.smooth_metrics(cpu_pct, mem_pct);
        self.pulse_phase = (self.pulse_phase + 0.22) % std::f32::consts::TAU;
        let t = self.theme;
        if self.painter.begin(hwnd, t.panel).is_err() {
            return;
        }
        let ideal = pill_dimensions(cfg, gpu_pct.is_some(), disk_pct.is_some());
        let (w, h) = self.painter.viewport_dip();
        self.width = w;
        self.height = h;
        self.clean_btn_rect = None;

        let radius = match cfg.style {
            PillStyle::Compact => h * 0.5,
            PillStyle::Card => 13.0,
            PillStyle::Micro => 7.0,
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
        let disk_col = t.metric_color(MetricKind::Disk);

        if w + 0.5 < ideal.0 || h + 0.5 < ideal.1 {
            self.paint_constrained(
                cfg.metrics,
                cfg.byte_unit,
                false,
                metrics,
                cpu,
                mem,
                t.text_1,
            );
            self.painter.end();
            return;
        }

        match cfg.style {
            PillStyle::Compact => {
                self.painter.fill_circle(14.0, h * 0.5, halo_r, &dot_halo);
                self.painter.fill_circle(14.0, h * 0.5, 3.0, &dot_color);
                let mut x = 24.0;
                let mut first = true;
                let draw_sep = |p: &mut Painter, sx: f32| {
                    p.draw_line(sx + 5.5, 10.0, sx + 5.5, h - 10.0, 1.0, &t.border_strong);
                };

                if cfg.metrics.has(METRIC_CPU) {
                    let lbl = fmt_pill_pct(&mut self.text_buf, "CPU ", cpu, true);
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
                if cfg.metrics.has(METRIC_MEM) {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let lbl = fmt_pill_pct(&mut self.text_buf, "MEM ", mem, true);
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
                if cfg.metrics.has(METRIC_NET) {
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
                if cfg.metrics.has(METRIC_GPU)
                    && let Some(g) = gpu_pct
                {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let gpu = g.round().clamp(0.0, 100.0) as u8;
                    self.painter.fill_circle(x + 3.0, h * 0.5, 2.5, &gpu_col);
                    let lbl = fmt_pill_pct(&mut self.text_buf, "GPU ", gpu, true);
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x + 9.0, 0.0, 56.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
                    );
                    x += 62.0;
                    first = false;
                }
                if cfg.metrics.has(METRIC_DISK)
                    && let Some(d) = disk_pct
                {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 12.0;
                    }
                    let dsk = d.round().clamp(0.0, 100.0) as u8;
                    self.painter.fill_circle(x + 3.0, h * 0.5, 2.5, &disk_col);
                    let lbl = fmt_pill_pct(&mut self.text_buf, "DSK ", dsk, true);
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

                let pod_y = 31.0;
                let pod_h = 46.0;
                let pod_w = (w - 20.0 - 8.0) * 0.5;
                let cpu_pod = Rect::new(10.0, pod_y, pod_w, pod_h);
                let mem_pod = Rect::new(10.0 + pod_w + 8.0, pod_y, pod_w, pod_h);

                for pod in [cpu_pod, mem_pod] {
                    self.painter.fill_rounded_rect(pod, 8.0, &t.subtle);
                    self.painter.stroke_rounded_rect(pod, 8.0, 1.0, &t.border);
                }

                self.painter.draw_text(
                    "CPU",
                    Rect::new(cpu_pod.x + 9.0, cpu_pod.y + 4.0, 44.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    fmt_pill_pct(&mut self.text_buf, "", cpu, false),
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

                self.painter.draw_text(
                    "MEMORY",
                    Rect::new(mem_pod.x + 9.0, mem_pod.y + 4.0, 64.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    fmt_pill_pct(&mut self.text_buf, "", mem, false),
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

                let foot_y = pod_y + pod_h + 6.0;
                self.painter
                    .draw_line(10.0, foot_y, w - 10.0, foot_y, 1.0, &t.border);
                let show_gpu = cfg.metrics.has(METRIC_GPU) && gpu_pct.is_some();
                let show_disk = cfg.metrics.has(METRIC_DISK) && disk_pct.is_some();
                if cfg.metrics.has(METRIC_NET) {
                    let net = crate::format_text(
                        &mut self.text_buf,
                        format_args!(
                            "↓{}  ↑{}",
                            PillRate(rx_bps, cfg.byte_unit),
                            PillRate(tx_bps, cfg.byte_unit)
                        ),
                    );
                    let net_w = if show_gpu && show_disk { 134.0 } else { 150.0 };
                    self.painter.draw_text(
                        net,
                        Rect::new(10.0, foot_y + 3.0, net_w, 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
                    );
                }
                let mut chip_right = w - 10.0;
                if show_disk && let Some(d) = disk_pct {
                    let dsk = d.round().clamp(0.0, 100.0) as u8;
                    let cw = if show_gpu { 52.0 } else { 62.0 };
                    let chip_r = Rect::new(chip_right - cw, foot_y + 3.0, cw, 16.0);
                    self.painter.fill_rounded_rect(chip_r, 4.5, &t.subtle);
                    self.painter
                        .fill_circle(chip_r.x + 6.5, chip_r.y + 8.0, 2.2, &disk_col);
                    let prefix = if show_gpu { "D " } else { "DSK " };
                    self.painter.draw_text(
                        fmt_pill_pct(&mut self.text_buf, prefix, dsk, true),
                        Rect::new(chip_r.x + 12.0, chip_r.y, chip_r.w - 14.0, chip_r.h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_2,
                    );
                    chip_right -= cw + 4.0;
                }
                if show_gpu && let Some(g) = gpu_pct {
                    let gpu = g.round().clamp(0.0, 100.0) as u8;
                    let cw = if show_disk { 52.0 } else { 62.0 };
                    let chip_r = Rect::new(chip_right - cw, foot_y + 3.0, cw, 16.0);
                    self.painter.fill_rounded_rect(chip_r, 4.5, &t.subtle);
                    self.painter
                        .fill_circle(chip_r.x + 6.5, chip_r.y + 8.0, 2.2, &gpu_col);
                    let prefix = if show_disk { "G " } else { "GPU " };
                    self.painter.draw_text(
                        fmt_pill_pct(&mut self.text_buf, prefix, gpu, true),
                        Rect::new(chip_r.x + 12.0, chip_r.y, chip_r.w - 14.0, chip_r.h),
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
                if cfg.metrics.has(METRIC_CPU) {
                    let lbl = fmt_pill_pct(&mut self.text_buf, "C ", cpu, true);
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
                if cfg.metrics.has(METRIC_MEM) {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let lbl = fmt_pill_pct(&mut self.text_buf, "M ", mem, true);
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
                if cfg.metrics.has(METRIC_NET) {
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
                if cfg.metrics.has(METRIC_GPU)
                    && let Some(g) = gpu_pct
                {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let gpu = g.round().clamp(0.0, 100.0) as u8;
                    let lbl = fmt_pill_pct(&mut self.text_buf, "G ", gpu, true);
                    self.painter.draw_text(
                        lbl,
                        Rect::new(x, 0.0, 46.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_3,
                    );
                    x += 46.0;
                    first = false;
                }
                if cfg.metrics.has(METRIC_DISK)
                    && let Some(d) = disk_pct
                {
                    if !first {
                        draw_sep(&mut self.painter, x);
                        x += 10.0;
                    }
                    let dsk = d.round().clamp(0.0, 100.0) as u8;
                    let lbl = fmt_pill_pct(&mut self.text_buf, "D ", dsk, true);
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

    /// Renders a borderless dual-row taskbar strip adapted to the Windows taskbar light/dark theme.
    pub fn paint_taskbar(&mut self, hwnd: HWND, cfg: &TaskbarDisplayConfig, metrics: PillMetrics) {
        let (_disp_cpu, _disp_mem, cpu, mem) =
            self.smooth_metrics(metrics.cpu_pct, metrics.mem_pct);
        let (bg, hover_bg, text_primary, text_secondary, theme_ref) = if cfg.dark_taskbar {
            (
                D2D1_COLOR_F {
                    r: 0.11,
                    g: 0.11,
                    b: 0.11,
                    a: 1.0,
                },
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.08,
                },
                D2D1_COLOR_F {
                    r: 0.95,
                    g: 0.95,
                    b: 0.95,
                    a: 1.0,
                },
                D2D1_COLOR_F {
                    r: 0.72,
                    g: 0.72,
                    b: 0.72,
                    a: 1.0,
                },
                Theme::dark(),
            )
        } else {
            (
                D2D1_COLOR_F {
                    r: 0.953,
                    g: 0.953,
                    b: 0.953,
                    a: 1.0,
                },
                D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.06,
                },
                D2D1_COLOR_F {
                    r: 0.10,
                    g: 0.10,
                    b: 0.10,
                    a: 1.0,
                },
                D2D1_COLOR_F {
                    r: 0.34,
                    g: 0.34,
                    b: 0.34,
                    a: 1.0,
                },
                Theme::light(),
            )
        };

        if self.painter.begin(hwnd, bg).is_err() {
            return;
        }
        let ideal = taskbar_dimensions(cfg, metrics.gpu_pct.is_some(), metrics.disk_pct.is_some());
        let (w, h) = self.painter.viewport_dip();
        self.width = w;
        self.height = h;
        self.clean_btn_rect = None;

        if self.hover.is_some() {
            self.painter.fill_rounded_rect(
                Rect::new(1.0, 2.0, (w - 2.0).max(0.0), (h - 4.0).max(0.0)),
                4.0,
                &hover_bg,
            );
        }

        if w + 0.5 < ideal.0 || h + 0.5 < ideal.1 {
            self.paint_constrained(
                cfg.metrics,
                cfg.byte_unit,
                cfg.vertical,
                metrics,
                cpu,
                mem,
                text_primary,
            );
            self.painter.end();
            return;
        }

        if cfg.vertical {
            let mut y = 4.0;
            for bit in [METRIC_CPU, METRIC_MEM, METRIC_NET, METRIC_GPU, METRIC_DISK] {
                if !cfg.metrics.has(bit) {
                    continue;
                }
                if bit == METRIC_NET {
                    let up = crate::format_text(
                        &mut self.text_buf,
                        format_args!("↑{}", PillRate(metrics.tx_bps, cfg.byte_unit)),
                    );
                    self.painter.draw_text(
                        up,
                        Rect::new(2.0, y, w - 4.0, 14.0),
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        &text_secondary,
                    );
                    let dn = crate::format_text(
                        &mut self.text_buf,
                        format_args!("↓{}", PillRate(metrics.rx_bps, cfg.byte_unit)),
                    );
                    self.painter.draw_text(
                        dn,
                        Rect::new(2.0, y + 14.0, w - 4.0, 14.0),
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        &text_primary,
                    );
                    y += 34.0;
                } else if let Some((label, val, pct)) =
                    scalar_metric_value(bit, cpu, mem, metrics.gpu_pct, metrics.disk_pct)
                {
                    let col = crate::components::widgets::threshold_metric_color(
                        &theme_ref,
                        pct,
                        text_primary,
                    );
                    self.painter.draw_text(
                        label,
                        Rect::new(2.0, y, w - 4.0, 11.0),
                        FontStyle::Small,
                        TextAlign::Center,
                        &text_secondary,
                    );
                    let txt = fmt_pill_pct(&mut self.text_buf, "", val, true);
                    self.painter.draw_text(
                        txt,
                        Rect::new(2.0, y + 10.0, w - 4.0, 13.0),
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        &col,
                    );
                    y += 28.0;
                }
            }
            self.painter.end();
            return;
        }

        let (cols, count) = taskbar_columns(
            cfg.metrics,
            metrics.gpu_pct.is_some(),
            metrics.disk_pct.is_some(),
        );
        if count == 0 {
            self.painter.draw_text(
                "Velt",
                Rect::new(0.0, 0.0, w, h),
                FontStyle::Small,
                TextAlign::Center,
                &text_secondary,
            );
            self.painter.end();
            return;
        }

        let row_h = ((h - 4.0) * 0.5).max(12.0);
        let top_y = (h - row_h * 2.0) * 0.5;
        let bot_y = top_y + row_h;
        let mut x = TASKBAR_PAD_X;
        for col in cols.into_iter().take(count).flatten() {
            let cw = col.width();
            match col {
                TaskbarColumn::Pair(top_bit, bot_bit) => {
                    if let Some(bot) = bot_bit {
                        self.draw_taskbar_scalar(
                            Rect::new(x, top_y, cw, row_h),
                            top_bit,
                            cpu,
                            mem,
                            metrics,
                            &theme_ref,
                            text_primary,
                        );
                        self.draw_taskbar_scalar(
                            Rect::new(x, bot_y, cw, row_h),
                            bot,
                            cpu,
                            mem,
                            metrics,
                            &theme_ref,
                            text_primary,
                        );
                    } else {
                        self.draw_taskbar_scalar(
                            Rect::new(x, 0.0, cw, h),
                            top_bit,
                            cpu,
                            mem,
                            metrics,
                            &theme_ref,
                            text_primary,
                        );
                    }
                }
                TaskbarColumn::Net => {
                    let up = crate::format_text(
                        &mut self.text_buf,
                        format_args!("↑ {}", PillRate(metrics.tx_bps, cfg.byte_unit)),
                    );
                    self.painter.draw_text(
                        up,
                        Rect::new(x, top_y, cw, row_h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &text_secondary,
                    );
                    let dn = crate::format_text(
                        &mut self.text_buf,
                        format_args!("↓ {}", PillRate(metrics.rx_bps, cfg.byte_unit)),
                    );
                    self.painter.draw_text(
                        dn,
                        Rect::new(x, bot_y, cw, row_h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &text_primary,
                    );
                }
            }
            x += cw + TASKBAR_COL_GAP;
        }

        self.painter.end();
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_taskbar_scalar(
        &mut self,
        rect: Rect,
        bit: u8,
        cpu: u8,
        mem: u8,
        metrics: PillMetrics,
        theme_ref: &Theme,
        base_color: D2D1_COLOR_F,
    ) {
        let Some((prefix, val, pct)) =
            scalar_metric_prefix(bit, cpu, mem, metrics.gpu_pct, metrics.disk_pct)
        else {
            return;
        };
        let col = crate::components::widgets::threshold_metric_color(theme_ref, pct, base_color);
        let txt = fmt_pill_pct(&mut self.text_buf, prefix, val, true);
        self.painter
            .draw_text(txt, rect, FontStyle::SmallMono, TextAlign::Left, &col);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_constrained(
        &mut self,
        enabled_metrics: MonitorMetrics,
        byte_unit: velt_core::ByteUnit,
        vertical: bool,
        metrics: PillMetrics,
        cpu: u8,
        mem: u8,
        text_color: D2D1_COLOR_F,
    ) {
        let enabled = [
            enabled_metrics.has(METRIC_CPU),
            enabled_metrics.has(METRIC_MEM),
            enabled_metrics.has(METRIC_NET),
            enabled_metrics.has(METRIC_GPU) && metrics.gpu_pct.is_some(),
            enabled_metrics.has(METRIC_DISK) && metrics.disk_pct.is_some(),
        ];
        let count = enabled.into_iter().filter(|&on| on).count();
        if count == 0 {
            return;
        }
        let rows = if vertical {
            count
        } else if self.height >= 28.0 {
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
                0 => fmt_pill_pct(&mut self.text_buf, "C ", cpu, false),
                1 => fmt_pill_pct(&mut self.text_buf, "M ", mem, false),
                2 => crate::format_text(
                    &mut self.text_buf,
                    format_args!(
                        "↓{} ↑{}",
                        PillRate(metrics.rx_bps, byte_unit),
                        PillRate(metrics.tx_bps, byte_unit)
                    ),
                ),
                3 => crate::format_text(
                    &mut self.text_buf,
                    format_args!(
                        "G {:.0}%",
                        Fixed::new(metrics.gpu_pct.unwrap_or(0.0).clamp(0.0, 100.0))
                    ),
                ),
                _ => crate::format_text(
                    &mut self.text_buf,
                    format_args!(
                        "D {:.0}%",
                        Fixed::new(metrics.disk_pct.unwrap_or(0.0).clamp(0.0, 100.0))
                    ),
                ),
            };
            let cell = Rect::new(
                content.x + (index % cols) as f32 * cell_w,
                content.y + (index / cols) as f32 * cell_h,
                cell_w,
                cell_h,
            );
            self.painter.draw_fitted_text(text, cell, text_color);
            index += 1;
        }
    }

    fn draw_mini_bar(&mut self, x: f32, y: f32, w: f32, h: f32, pct: f32, color: D2D1_COLOR_F) {
        let t = self.theme;
        let bar_color = crate::components::widgets::threshold_metric_color(&t, pct, color);
        crate::components::widgets::draw_progress_bar(
            &self.painter,
            &t,
            Rect::new(x, y, w, h),
            pct,
            bar_color,
            2.0,
            0.0,
        );
    }
}

fn scalar_metric_value(
    bit: u8,
    cpu: u8,
    mem: u8,
    gpu_pct: Option<f32>,
    disk_pct: Option<f32>,
) -> Option<(&'static str, u8, f32)> {
    match bit {
        METRIC_CPU => Some(("CPU", cpu, cpu as f32)),
        METRIC_MEM => Some(("MEM", mem, mem as f32)),
        METRIC_GPU => gpu_pct.map(|g| {
            let clamped = g.clamp(0.0, 100.0);
            ("GPU", clamped.round() as u8, clamped)
        }),
        METRIC_DISK => disk_pct.map(|d| {
            let clamped = d.clamp(0.0, 100.0);
            ("DSK", clamped.round() as u8, clamped)
        }),
        _ => None,
    }
}

fn scalar_metric_prefix(
    bit: u8,
    cpu: u8,
    mem: u8,
    gpu_pct: Option<f32>,
    disk_pct: Option<f32>,
) -> Option<(&'static str, u8, f32)> {
    let (label, val, pct) = scalar_metric_value(bit, cpu, mem, gpu_pct, disk_pct)?;
    let prefix = match label {
        "CPU" => "CPU ",
        "MEM" => "MEM ",
        "GPU" => "GPU ",
        _ => "DSK ",
    };
    Some((prefix, val, pct))
}

struct PillRate(u64, velt_core::ByteUnit);

impl fmt::Display for PillRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        velt_core::write_compact_rate(f, self.0, self.1)
    }
}

pub fn format_pill_rate(bps: u64) -> String {
    PillRate(bps, velt_core::ByteUnit::Legacy).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use velt_core::METRIC_ALL_MASK;

    #[test]
    fn pill_rates_follow_byte_unit_setting() {
        use velt_core::ByteUnit;
        assert_eq!(
            PillRate(1_048_576, ByteUnit::BinaryIec).to_string(),
            "1.0Mi"
        );
        assert_eq!(PillRate(1_000_000, ByteUnit::DecimalSi).to_string(), "1.0M");
        assert_eq!(PillRate(1024, ByteUnit::BinaryIec).to_string(), "1Ki");
        assert_eq!(PillRate(1000, ByteUnit::DecimalSi).to_string(), "1K");
        assert_eq!(PillRate(512, ByteUnit::Legacy).to_string(), "512B");
    }

    #[test]
    fn pill_dimensions_vary_across_styles_gpu_and_disk() {
        let mut cfg = PillDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_ALL_MASK),
            ..Default::default()
        };
        let (cw_base, ch) = pill_dimensions(&cfg, false, false);
        assert_eq!(ch, PILL_COMPACT_H);
        let (cw_gpu, _) = pill_dimensions(&cfg, true, false);
        let (cw_both, _) = pill_dimensions(&cfg, true, true);
        assert!(cw_gpu > cw_base);
        assert!(cw_both > cw_gpu);

        cfg.style = PillStyle::Card;
        let (_, card_h) = pill_dimensions(&cfg, true, true);
        assert_eq!(card_h, PILL_CARD_H);

        cfg.style = PillStyle::Micro;
        let (mw_base, micro_h) = pill_dimensions(&cfg, false, false);
        let (mw_both, _) = pill_dimensions(&cfg, true, true);
        assert_eq!(micro_h, PILL_MICRO_H);
        assert!(mw_both > mw_base);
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
    fn taskbar_dual_row_columns_pack_enabled_metrics_dynamically() {
        // Default: CPU + MEM + NET => 2 columns: Pair(CPU, MEM) + Net
        let (cols, n) = taskbar_columns(MonitorMetrics::DEFAULT_TASKBAR, true, true);
        assert_eq!(n, 2);
        assert_eq!(
            cols[0],
            Some(TaskbarColumn::Pair(METRIC_CPU, Some(METRIC_MEM)))
        );
        assert_eq!(cols[1], Some(TaskbarColumn::Net));
        let default_w = taskbar_dimensions(&TaskbarDisplayConfig::default(), true, true).0;
        assert_eq!(
            default_w,
            TASKBAR_PAD_X * 2.0 + TASKBAR_PAIR_COL_W + TASKBAR_COL_GAP + TASKBAR_NET_COL_W
        );

        // All 5 metrics => 3 columns: Pair(CPU, MEM), Pair(GPU, DISK), Net
        let all_cfg = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_ALL_MASK),
            ..Default::default()
        };
        let (all_cols, all_n) = taskbar_columns(all_cfg.metrics, true, true);
        assert_eq!(all_n, 3);
        assert_eq!(
            all_cols[1],
            Some(TaskbarColumn::Pair(METRIC_GPU, Some(METRIC_DISK)))
        );
        assert_eq!(all_cols[2], Some(TaskbarColumn::Net));
        let all_w = taskbar_dimensions(&all_cfg, true, true).0;
        assert!(all_w > default_w);

        // Single metric (CPU only) => 1 compact column without trailing whitespace
        let cpu_only = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_CPU),
            ..Default::default()
        };
        let (one_cols, one_n) = taskbar_columns(cpu_only.metrics, true, true);
        assert_eq!(one_n, 1);
        assert_eq!(one_cols[0], Some(TaskbarColumn::Pair(METRIC_CPU, None)));
        assert_eq!(
            taskbar_dimensions(&cpu_only, true, true),
            (TASKBAR_PAD_X * 2.0 + TASKBAR_PAIR_COL_W, TASKBAR_BAND_H)
        );

        // Net only => 1 net column
        let net_only = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_NET),
            ..Default::default()
        };
        assert_eq!(
            taskbar_dimensions(&net_only, true, true),
            (TASKBAR_PAD_X * 2.0 + TASKBAR_NET_COL_W, TASKBAR_BAND_H)
        );

        // Vertical taskbar stays narrow and grows vertically
        let vert_cfg = TaskbarDisplayConfig {
            vertical: true,
            ..all_cfg
        };
        let (vw, vh) = taskbar_dimensions(&vert_cfg, true, true);
        assert_eq!(vw, 54.0);
        assert!(vh > vw);
    }
}
