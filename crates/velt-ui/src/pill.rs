//! Direct2D floating performance window (`Compact`, `Card`, `Micro`) and borderless dual-row taskbar view.

use std::fmt;
use velt_core::{
    Fixed, METRIC_CPU, METRIC_DISK, METRIC_GPU, METRIC_MEM, METRIC_NET, METRIC_NPU, METRIC_TEMP,
    MonitorMetrics, PillSurface, TaskbarLayoutMode,
};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

use crate::painter::{FontStyle, Painter, Rect, RenderPreference, TextAlign};
use crate::theme::{MetricKind, Theme, ThemeMode};

pub const PILL_COMPACT_H: f32 = 42.0;
pub const PILL_CARD_H: f32 = 128.0;
pub const PILL_MICRO_H: f32 = 28.0;
pub const PILL_RING_W: f32 = 192.0;
pub const PILL_RING_H: f32 = 148.0;
pub const TASKBAR_BAND_H: f32 = 36.0;

const TASKBAR_PAD_LEFT: f32 = 8.0;
const TASKBAR_PAD_RIGHT: f32 = 10.0;
const TASKBAR_BRAND_BADGE_W: f32 = 18.0;
const TASKBAR_BRAND_DIV_W: f32 = 9.0;
const TASKBAR_LEADING_W: f32 = TASKBAR_PAD_LEFT + TASKBAR_BRAND_BADGE_W + TASKBAR_BRAND_DIV_W;
const TASKBAR_DUAL_LEADING_W: f32 = 28.0;
const TASKBAR_SEP_W: f32 = 10.0;
const TASKBAR_BAR_METRIC_W: f32 = 68.0;
const TASKBAR_STACK_METRIC_W: f32 = 46.0;
const TASKBAR_PAIR_COL_W: f32 = 68.0;
const TASKBAR_NET_COL_W: f32 = 68.0;
const TASKBAR_TRAY_BADGE_W: f32 = 20.0;
const TASKBAR_SPLIT_GAP: f32 = 8.0;
const TASKBAR_SPLIT_POD_PAD_X: f32 = 8.0;
const TASKBAR_VERTICAL_W: f32 = 60.0;
const TASKBAR_LABEL_W: f32 = 30.0;
const TASKBAR_PCT_W: f32 = 38.0;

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
    Ring = 3,
}

impl PillStyle {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Card,
            2 => Self::Micro,
            3 => Self::Ring,
            _ => Self::Compact,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "灵动胶囊",
            Self::Card => "精工面板",
            Self::Micro => "极简微条",
            Self::Ring => "环形仪表",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillDisplayConfig {
    pub style: PillStyle,
    pub surface: PillSurface,
    pub byte_unit: velt_core::ByteUnit,
    pub metrics: MonitorMetrics,
    pub show_bars: bool,
}

impl Default for PillDisplayConfig {
    fn default() -> Self {
        Self {
            style: PillStyle::Compact,
            surface: PillSurface::FollowTheme,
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
    pub layout_mode: TaskbarLayoutMode,
    pub show_tray_preview: bool,
    pub vertical: bool,
    pub dark_taskbar: bool,
}

impl Default for TaskbarDisplayConfig {
    fn default() -> Self {
        Self {
            byte_unit: velt_core::ByteUnit::Legacy,
            metrics: MonitorMetrics::DEFAULT_TASKBAR,
            layout_mode: TaskbarLayoutMode::CompactSingle,
            show_tray_preview: false,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarSegmentKind {
    Cpu,
    Mem,
    Net,
    Gpu,
    Disk,
}

impl TaskbarSegmentKind {
    pub const fn width(self) -> f32 {
        match self {
            Self::Cpu | Self::Mem => TASKBAR_BAR_METRIC_W,
            Self::Net => TASKBAR_NET_COL_W,
            Self::Gpu | Self::Disk => TASKBAR_STACK_METRIC_W,
        }
    }
}

/// Returns enabled horizontal taskbar segments in display order without heap allocation.
pub fn taskbar_compact_segments(
    metrics: MonitorMetrics,
    has_gpu_sample: bool,
    has_disk_sample: bool,
) -> ([Option<TaskbarSegmentKind>; 5], usize) {
    let mut segs = [None; 5];
    let mut n = 0usize;
    if metrics.has(METRIC_CPU) {
        segs[n] = Some(TaskbarSegmentKind::Cpu);
        n += 1;
    }
    if metrics.has(METRIC_MEM) {
        segs[n] = Some(TaskbarSegmentKind::Mem);
        n += 1;
    }
    if metrics.has(METRIC_NET) {
        segs[n] = Some(TaskbarSegmentKind::Net);
        n += 1;
    }
    if metrics.has(METRIC_GPU) && has_gpu_sample {
        segs[n] = Some(TaskbarSegmentKind::Gpu);
        n += 1;
    }
    if metrics.has(METRIC_DISK) && has_disk_sample {
        segs[n] = Some(TaskbarSegmentKind::Disk);
        n += 1;
    }
    (segs, n)
}

pub fn taskbar_dimensions(
    cfg: &TaskbarDisplayConfig,
    has_gpu_sample: bool,
    has_disk_sample: bool,
) -> (f32, f32) {
    if cfg.vertical {
        let mut h = 10.0;
        let mut segs = 0;
        for (bit, avail, seg_h) in [
            (METRIC_CPU, true, 26.0),
            (METRIC_MEM, true, 26.0),
            (METRIC_NET, true, 30.0),
            (METRIC_GPU, has_gpu_sample, 26.0),
            (METRIC_DISK, has_disk_sample, 26.0),
        ] {
            if cfg.metrics.has(bit) && avail {
                h += seg_h;
                segs += 1;
            }
        }
        if segs == 0 {
            h += 24.0;
        } else {
            h += (segs - 1) as f32 * 6.0;
        }
        return (TASKBAR_VERTICAL_W, h.max(48.0));
    }

    match cfg.layout_mode {
        TaskbarLayoutMode::CompactSingle => {
            let (segs, count) =
                taskbar_compact_segments(cfg.metrics, has_gpu_sample, has_disk_sample);
            if count == 0 {
                let extra = if cfg.show_tray_preview {
                    TASKBAR_SEP_W + TASKBAR_TRAY_BADGE_W
                } else {
                    0.0
                };
                return (68.0 + extra, TASKBAR_BAND_H);
            }
            let mut w = TASKBAR_LEADING_W + (count - 1) as f32 * TASKBAR_SEP_W + TASKBAR_PAD_RIGHT;
            for seg in segs.into_iter().take(count).flatten() {
                w += seg.width();
            }
            if cfg.show_tray_preview {
                w += TASKBAR_SEP_W + TASKBAR_TRAY_BADGE_W;
            }
            (w, TASKBAR_BAND_H)
        }
        TaskbarLayoutMode::DualRow => {
            let (cols, count) = taskbar_columns(cfg.metrics, has_gpu_sample, has_disk_sample);
            if count == 0 {
                let extra = if cfg.show_tray_preview {
                    TASKBAR_SEP_W + TASKBAR_TRAY_BADGE_W
                } else {
                    0.0
                };
                return (68.0 + extra, TASKBAR_BAND_H);
            }
            let mut w =
                TASKBAR_DUAL_LEADING_W + (count - 1) as f32 * TASKBAR_SEP_W + TASKBAR_PAD_RIGHT;
            for col in cols.into_iter().take(count).flatten() {
                w += col.width();
            }
            if cfg.show_tray_preview {
                w += TASKBAR_SEP_W + TASKBAR_TRAY_BADGE_W;
            }
            (w, TASKBAR_BAND_H)
        }
        TaskbarLayoutMode::SplitDual => {
            let (segs, count) =
                taskbar_compact_segments(cfg.metrics, has_gpu_sample, has_disk_sample);
            if count == 0 {
                let extra = if cfg.show_tray_preview {
                    TASKBAR_SEP_W + TASKBAR_TRAY_BADGE_W
                } else {
                    0.0
                };
                return (68.0 + extra, TASKBAR_BAND_H);
            }
            let mut scalar_count = 0usize;
            let mut scalar_w = 0.0_f32;
            let mut has_net = false;
            for seg in segs.into_iter().take(count).flatten() {
                if seg == TaskbarSegmentKind::Net {
                    has_net = true;
                } else {
                    scalar_w += seg.width();
                    scalar_count += 1;
                }
            }
            let mut w = TASKBAR_LEADING_W;
            if scalar_count > 0 {
                w += scalar_w + (scalar_count - 1) as f32 * TASKBAR_SEP_W;
            }
            if has_net {
                if scalar_count > 0 {
                    w += TASKBAR_SPLIT_GAP;
                }
                w += TASKBAR_NET_COL_W + TASKBAR_SPLIT_POD_PAD_X * 2.0;
            }
            if cfg.show_tray_preview {
                w += TASKBAR_SPLIT_GAP + TASKBAR_TRAY_BADGE_W;
            }
            w += if has_net || cfg.show_tray_preview {
                8.0
            } else {
                TASKBAR_PAD_RIGHT
            };
            (w, TASKBAR_BAND_H)
        }
    }
}

pub fn pill_dimensions(
    cfg: &PillDisplayConfig,
    has_gpu_sample: bool,
    has_disk_sample: bool,
) -> (f32, f32) {
    let show_gpu = cfg.metrics.has(METRIC_GPU) && has_gpu_sample;
    let show_disk = cfg.metrics.has(METRIC_DISK) && has_disk_sample;
    let show_npu = cfg.metrics.has(METRIC_NPU);
    let show_temp = cfg.metrics.has(METRIC_TEMP);
    match cfg.style {
        PillStyle::Compact => {
            let mut w = 68.0; // left grip + velt bars + right clean icon button
            let mut segs = 0;
            for (on, seg_w) in [
                (cfg.metrics.has(METRIC_CPU), 66.0),
                (cfg.metrics.has(METRIC_MEM), 66.0),
                (cfg.metrics.has(METRIC_NET), 78.0),
                (show_gpu, 44.0),
                (show_npu, 44.0),
                (show_disk, 52.0),
                (show_temp, 42.0),
            ] {
                if on {
                    w += seg_w;
                    segs += 1;
                }
            }
            if segs == 0 {
                w += 72.0;
            } else {
                w += (segs - 1) as f32 * 10.0;
            }
            (w.max(140.0), PILL_COMPACT_H)
        }
        PillStyle::Card => (296.0, PILL_CARD_H),
        PillStyle::Micro => {
            let mut w = 26.0;
            let mut segs = 0;
            for (on, seg_w) in [
                (cfg.metrics.has(METRIC_CPU), 46.0),
                (cfg.metrics.has(METRIC_MEM), 46.0),
                (cfg.metrics.has(METRIC_NET), 104.0),
                (show_gpu, 46.0),
                (show_npu, 46.0),
                (show_disk, 46.0),
                (show_temp, 38.0),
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
            (w.max(108.0), PILL_MICRO_H)
        }
        PillStyle::Ring => (PILL_RING_W, PILL_RING_H),
    }
}

pub fn status_dot_color(theme: &Theme, cpu_pct: f32, mem_pct: f32) -> D2D1_COLOR_F {
    crate::components::widgets::threshold_metric_color(theme, cpu_pct.max(mem_pct), theme.accent)
}

#[derive(Clone, Copy)]
pub struct PillMetrics {
    pub cpu_pct: f32,
    pub mem_pct: f32,
    pub mem_used_bytes: u64,
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub gpu_pct: Option<f32>,
    pub npu_pct: Option<f32>,
    pub disk_pct: Option<f32>,
    pub temp_celsius: Option<u32>,
    pub cpu_spark: [f32; 16],
}

fn resolve_pill_theme(base: &Theme, surface: PillSurface) -> Theme {
    match surface {
        PillSurface::FollowTheme => *base,
        PillSurface::Frosted => {
            let mut t = *base;
            if t.mode == ThemeMode::Light {
                t.panel = D2D1_COLOR_F {
                    r: 0.985,
                    g: 0.988,
                    b: 0.992,
                    a: 0.94,
                };
                t.subtle = D2D1_COLOR_F {
                    r: 0.945,
                    g: 0.953,
                    b: 0.965,
                    a: 0.90,
                };
            } else {
                t.panel = D2D1_COLOR_F {
                    r: 0.14,
                    g: 0.145,
                    b: 0.16,
                    a: 0.92,
                };
            }
            t
        }
        PillSurface::CarbonDark => {
            Theme::with_custom_accent(ThemeMode::Dark, base.accent_color, base.custom_accent_hex)
        }
    }
}

fn draw_velt_four_bars(painter: &Painter, x: f32, cy: f32, color: &D2D1_COLOR_F) {
    let heights = [4.0, 9.0, 6.0, 3.0];
    for (i, h) in heights.into_iter().enumerate() {
        painter.fill_rounded_rect(
            Rect::new(x + i as f32 * 2.6, cy - h * 0.5, 1.8, h),
            0.9,
            color,
        );
    }
}

fn draw_grip_dots(painter: &Painter, x: f32, cy: f32, color: &D2D1_COLOR_F) {
    for row in 0..3 {
        for col in 0..2 {
            painter.fill_circle(
                x + col as f32 * 3.0,
                cy - 3.0 + row as f32 * 3.0,
                0.95,
                color,
            );
        }
    }
}

fn draw_clean_sparkle(painter: &Painter, cx: f32, cy: f32, color: &D2D1_COLOR_F) {
    // 4-point sparkle star (diamond contour + axis rays) plus a small companion glint.
    let r = 4.6;
    let m = 1.45;
    let pts = [
        (cx, cy - r),
        (cx + m, cy - m),
        (cx + r, cy),
        (cx + m, cy + m),
        (cx, cy + r),
        (cx - m, cy + m),
        (cx - r, cy),
        (cx - m, cy - m),
    ];
    for i in 0..pts.len() {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[(i + 1) % pts.len()];
        painter.draw_line(x0, y0, x1, y1, 1.15, color);
    }
    painter.fill_circle(cx, cy, 1.25, color);
    painter.fill_circle(cx + 3.8, cy - 3.6, 0.9, color);
}

/// Renders any of the 4 floating widget styles into `rect` without heap allocation.
/// Shared by both the real floating window and the live preview stage in Settings.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn draw_floating_pill_widget(
    painter: &Painter,
    base_theme: &Theme,
    rect: Rect,
    cfg: &PillDisplayConfig,
    metrics: PillMetrics,
    disp_cpu: f32,
    disp_mem: f32,
    text_buf: &mut String,
    hover: Option<(f32, f32)>,
    clean_btn_out: Option<&mut Option<Rect>>,
) {
    let t = resolve_pill_theme(base_theme, cfg.surface);
    let cpu = disp_cpu.round().clamp(0.0, 100.0) as u8;
    let mem = disp_mem.round().clamp(0.0, 100.0) as u8;
    let w = rect.w;
    let h = rect.h;
    let ox = rect.x;
    let oy = rect.y;
    let radius = match cfg.style {
        PillStyle::Compact => h * 0.5,
        PillStyle::Card => 14.0,
        PillStyle::Micro => 8.0,
        PillStyle::Ring => 14.0,
    };
    let card = Rect::new(ox + 0.5, oy + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));
    painter.fill_rounded_rect(card, radius, &t.panel);
    painter.stroke_rounded_rect(card, radius, 1.0, &t.border_strong);

    let cpu_col = t.metric_color(MetricKind::Cpu);
    let mem_col = t.metric_color(MetricKind::Memory);
    let gpu_col = t.metric_color(MetricKind::Gpu);
    let disk_col = t.metric_color(MetricKind::Disk);
    let npu_col = t.metric_color(MetricKind::Npu);

    match cfg.style {
        PillStyle::Compact => {
            draw_grip_dots(painter, ox + 11.0, oy + h * 0.5, &t.text_3);
            let badge_r = Rect::new(ox + 19.0, oy + (h - 18.0) * 0.5, 18.0, 18.0);
            painter.fill_rounded_rect(badge_r, 9.0, &t.subtle);
            draw_velt_four_bars(painter, badge_r.x + 4.5, badge_r.y + 9.0, &t.text_1);

            let mut x = ox + 43.0;
            let mut first = true;
            let draw_sep = |sx: f32| {
                painter.draw_line(
                    sx + 4.5,
                    oy + 9.0,
                    sx + 4.5,
                    oy + h - 9.0,
                    1.0,
                    &t.border_strong,
                );
            };
            painter.draw_line(
                ox + 39.5,
                oy + 9.0,
                ox + 39.5,
                oy + h - 9.0,
                1.0,
                &t.border_strong,
            );
            if cfg.metrics.has(METRIC_CPU) {
                let bw = 66.0;
                painter.draw_text(
                    "CPU",
                    Rect::new(x, oy + 7.0, 26.0, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                let pct = fmt_pill_pct(text_buf, "", cpu, false);
                painter.draw_text(
                    pct,
                    Rect::new(x + 26.0, oy + 6.0, 40.0, 17.0),
                    FontStyle::Mono,
                    TextAlign::Right,
                    &t.text_1,
                );
                if cfg.show_bars {
                    crate::components::widgets::draw_progress_bar(
                        painter,
                        &t,
                        Rect::new(x, oy + h - 10.0, bw, 3.0),
                        disp_cpu,
                        cpu_col,
                        1.5,
                        0.0,
                    );
                }
                x += bw;
                first = false;
            }
            if cfg.metrics.has(METRIC_MEM) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let bw = 66.0;
                painter.draw_text(
                    "MEM",
                    Rect::new(x, oy + 7.0, 28.0, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                let pct = fmt_pill_pct(text_buf, "", mem, false);
                painter.draw_text(
                    pct,
                    Rect::new(x + 28.0, oy + 6.0, 38.0, 17.0),
                    FontStyle::Mono,
                    TextAlign::Right,
                    &t.text_1,
                );
                if cfg.show_bars {
                    crate::components::widgets::draw_progress_bar(
                        painter,
                        &t,
                        Rect::new(x, oy + h - 10.0, bw, 3.0),
                        disp_mem,
                        mem_col,
                        1.5,
                        0.0,
                    );
                }
                x += bw;
                first = false;
            }
            if cfg.metrics.has(METRIC_NET) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let down = crate::format_text(
                    text_buf,
                    format_args!("↓ {}", PillRate(metrics.rx_bps, cfg.byte_unit)),
                );
                painter.draw_text(
                    down,
                    Rect::new(x, oy + 5.0, 78.0, 15.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
                let up = crate::format_text(
                    text_buf,
                    format_args!("↑ {}", PillRate(metrics.tx_bps, cfg.byte_unit)),
                );
                painter.draw_text(
                    up,
                    Rect::new(x, oy + 20.0, 78.0, 15.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_3,
                );
                x += 78.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_GPU)
                && let Some(g) = metrics.gpu_pct
            {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                painter.draw_text(
                    "GPU",
                    Rect::new(x, oy + 5.0, 44.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                let pct = fmt_pill_pct(text_buf, "", g.round().clamp(0.0, 100.0) as u8, false);
                painter.draw_text(
                    pct,
                    Rect::new(x, oy + 19.0, 44.0, 16.0),
                    FontStyle::Mono,
                    TextAlign::Left,
                    &gpu_col,
                );
                x += 44.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_NPU) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                painter.draw_text(
                    "NPU",
                    Rect::new(x, oy + 5.0, 44.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                let val = metrics.npu_pct.unwrap_or(0.0).round().clamp(0.0, 100.0) as u8;
                let pct = fmt_pill_pct(text_buf, "", val, false);
                painter.draw_text(
                    pct,
                    Rect::new(x, oy + 19.0, 44.0, 16.0),
                    FontStyle::Mono,
                    TextAlign::Left,
                    &npu_col,
                );
                x += 44.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_DISK)
                && let Some(d) = metrics.disk_pct
            {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                painter.draw_text(
                    "DSK",
                    Rect::new(x, oy + 5.0, 52.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                let pct = fmt_pill_pct(text_buf, "", d.round().clamp(0.0, 100.0) as u8, false);
                painter.draw_text(
                    pct,
                    Rect::new(x, oy + 19.0, 52.0, 16.0),
                    FontStyle::Mono,
                    TextAlign::Left,
                    &disk_col,
                );
                x += 52.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_TEMP) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let temp = metrics.temp_celsius.unwrap_or(51);
                let txt = crate::format_text(text_buf, format_args!("{temp}°"));
                painter.draw_text(
                    txt,
                    Rect::new(x, oy, 40.0, h),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
            }
            let btn_r = Rect::new(ox + w - 28.0, oy + (h - 22.0) * 0.5, 22.0, 22.0);
            if let Some(slot) = clean_btn_out {
                *slot = Some(btn_r);
            }
            let btn_hover = hover.is_some_and(|(hx, hy)| btn_r.contains(hx, hy));
            painter.fill_rounded_rect(btn_r, 11.0, &if btn_hover { t.accent } else { t.subtle });
            painter.stroke_rounded_rect(btn_r, 11.0, 1.0, &t.border);
            draw_clean_sparkle(
                painter,
                btn_r.x + btn_r.w * 0.5,
                btn_r.y + btn_r.h * 0.5,
                &if btn_hover { t.accent_inv } else { t.text_2 },
            );
        }
        PillStyle::Card => {
            draw_grip_dots(painter, ox + 12.0, oy + 18.0, &t.text_3);
            let badge_r = Rect::new(ox + 22.0, oy + 9.0, 18.0, 18.0);
            painter.fill_rounded_rect(badge_r, 6.0, &t.subtle);
            draw_velt_four_bars(painter, badge_r.x + 4.5, badge_r.y + 9.0, &t.text_1);
            painter.draw_text(
                "Velt",
                Rect::new(ox + 45.0, oy + 9.0, 38.0, 18.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            if cfg.metrics.has(METRIC_TEMP) || metrics.temp_celsius.is_some() {
                let temp = metrics.temp_celsius.unwrap_or(52);
                let txt = crate::format_text(text_buf, format_args!("· {temp}°C"));
                painter.draw_text(
                    txt,
                    Rect::new(ox + 82.0, oy + 10.0, 56.0, 16.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_3,
                );
            }
            let btn_r = Rect::new(ox + w - 76.0, oy + 8.0, 66.0, 22.0);
            if let Some(slot) = clean_btn_out {
                *slot = Some(btn_r);
            }
            let btn_hover = hover.is_some_and(|(hx, hy)| btn_r.contains(hx, hy));
            painter.fill_rounded_rect(btn_r, 6.0, &if btn_hover { t.accent } else { t.surface });
            if !btn_hover {
                painter.stroke_rounded_rect(btn_r, 6.0, 1.0, &t.border_strong);
            }
            painter.draw_text(
                "✦ 清理内存",
                btn_r,
                FontStyle::Small,
                TextAlign::Center,
                &if btn_hover { t.accent_inv } else { t.text_1 },
            );

            let pod_y = oy + 36.0;
            let pod_h = 58.0;
            let pod_w = (w - 28.0) * 0.5;
            let cpu_pod = Rect::new(ox + 10.0, pod_y, pod_w, pod_h);
            let mem_pod = Rect::new(ox + 18.0 + pod_w, pod_y, pod_w, pod_h);
            for pod in [cpu_pod, mem_pod] {
                painter.fill_rounded_rect(pod, 9.0, &t.subtle);
                painter.stroke_rounded_rect(pod, 9.0, 1.0, &t.border);
            }
            painter.draw_text(
                "CPU",
                Rect::new(cpu_pod.x + 10.0, cpu_pod.y + 7.0, 40.0, 15.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            let cpu_txt = fmt_pill_pct(text_buf, "", cpu, false);
            painter.draw_text(
                cpu_txt,
                Rect::new(cpu_pod.x + cpu_pod.w - 58.0, cpu_pod.y + 5.0, 48.0, 22.0),
                FontStyle::BodyMedium,
                TextAlign::Right,
                &t.text_1,
            );
            if cfg.show_bars {
                let spark_r = Rect::new(cpu_pod.x + 10.0, cpu_pod.y + 30.0, cpu_pod.w - 20.0, 20.0);
                painter.draw_sparkline(spark_r, &metrics.cpu_spark, 100.0, 1.6, cpu_col);
            }

            painter.draw_text(
                "内存",
                Rect::new(mem_pod.x + 10.0, mem_pod.y + 7.0, 44.0, 15.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            let mem_txt = fmt_pill_pct(text_buf, "", mem, false);
            painter.draw_text(
                mem_txt,
                Rect::new(mem_pod.x + 10.0, mem_pod.y + 21.0, 56.0, 20.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            text_buf.clear();
            crate::write_mem_unit(text_buf, metrics.mem_used_bytes, cfg.byte_unit);
            painter.draw_text(
                text_buf,
                Rect::new(mem_pod.x + 10.0, mem_pod.y + 40.0, 74.0, 14.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_3,
            );
            painter.draw_ring_progress(
                mem_pod.x + mem_pod.w - 22.0,
                mem_pod.y + 30.0,
                13.0,
                2.8,
                disp_mem,
                t.track,
                mem_col,
            );

            let foot_y = pod_y + pod_h + 8.0;
            painter.draw_line(ox + 10.0, foot_y, ox + w - 10.0, foot_y, 1.0, &t.border);
            if cfg.metrics.has(METRIC_NET) {
                let net = crate::format_text(
                    text_buf,
                    format_args!(
                        "↓ {}  ↑ {}",
                        PillRate(metrics.rx_bps, cfg.byte_unit),
                        PillRate(metrics.tx_bps, cfg.byte_unit)
                    ),
                );
                painter.draw_text(
                    net,
                    Rect::new(ox + 10.0, foot_y + 5.0, 178.0, 18.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
            }
            if cfg.metrics.has(METRIC_GPU)
                && let Some(g) = metrics.gpu_pct
            {
                let gpu = g.round().clamp(0.0, 100.0) as u8;
                let lbl = fmt_pill_pct(text_buf, "GPU ", gpu, false);
                painter.draw_text(
                    lbl,
                    Rect::new(ox + w - 82.0, foot_y + 5.0, 72.0, 18.0),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    &t.text_1,
                );
            }
        }
        PillStyle::Micro => {
            draw_grip_dots(painter, ox + 9.0, oy + h * 0.5, &t.text_3);
            let mut x = ox + 19.0;
            let mut first = true;
            let draw_sep = |sx: f32| {
                painter.draw_line(sx + 4.5, oy + 7.0, sx + 4.5, oy + h - 7.0, 1.0, &t.border);
            };
            if cfg.metrics.has(METRIC_CPU) {
                let lbl = fmt_pill_pct(text_buf, "C ", cpu, true);
                painter.draw_text(
                    lbl,
                    Rect::new(x, oy, 46.0, h - 2.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_1,
                );
                x += 46.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_MEM) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let lbl = fmt_pill_pct(text_buf, "M ", mem, true);
                painter.draw_text(
                    lbl,
                    Rect::new(x, oy, 46.0, h - 2.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_1,
                );
                x += 46.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_NET) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let net = crate::format_text(
                    text_buf,
                    format_args!(
                        "↓{} ↑{}",
                        PillRate(metrics.rx_bps, cfg.byte_unit),
                        PillRate(metrics.tx_bps, cfg.byte_unit)
                    ),
                );
                painter.draw_text(
                    net,
                    Rect::new(x, oy, 104.0, h - 2.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
                x += 104.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_GPU)
                && let Some(g) = metrics.gpu_pct
            {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let lbl = fmt_pill_pct(text_buf, "G ", g.round().clamp(0.0, 100.0) as u8, true);
                painter.draw_text(
                    lbl,
                    Rect::new(x, oy, 46.0, h - 2.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
                x += 46.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_NPU) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let val = metrics.npu_pct.unwrap_or(0.0).round().clamp(0.0, 100.0) as u8;
                let lbl = fmt_pill_pct(text_buf, "N ", val, true);
                painter.draw_text(
                    lbl,
                    Rect::new(x, oy, 46.0, h - 2.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
                x += 46.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_DISK)
                && let Some(d) = metrics.disk_pct
            {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let lbl = fmt_pill_pct(text_buf, "D ", d.round().clamp(0.0, 100.0) as u8, true);
                painter.draw_text(
                    lbl,
                    Rect::new(x, oy, 46.0, h - 2.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
                x += 46.0;
                first = false;
            }
            if cfg.metrics.has(METRIC_TEMP) {
                if !first {
                    draw_sep(x);
                    x += 10.0;
                }
                let temp = metrics.temp_celsius.unwrap_or(53);
                let txt = crate::format_text(text_buf, format_args!("{temp}°C"));
                painter.draw_text(
                    txt,
                    Rect::new(x, oy, 38.0, h - 2.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_2,
                );
            }
            if cfg.show_bars {
                let bar_w = (w - 12.0).max(4.0);
                let cpu_w = (bar_w * (disp_cpu / 100.0)).max(2.0);
                let mem_w = (bar_w * (disp_mem / 100.0)).min(bar_w - cpu_w).max(0.0);
                painter.fill_rounded_rect(
                    Rect::new(ox + 6.0, oy + h - 3.0, bar_w, 2.0),
                    1.0,
                    &t.track,
                );
                painter.fill_rounded_rect(
                    Rect::new(ox + 6.0, oy + h - 3.0, cpu_w, 2.0),
                    1.0,
                    &cpu_col,
                );
                if mem_w > 1.0 {
                    painter.fill_rounded_rect(
                        Rect::new(ox + 6.0 + cpu_w, oy + h - 3.0, mem_w, 2.0),
                        1.0,
                        &t.text_2,
                    );
                }
            }
        }
        PillStyle::Ring => {
            draw_grip_dots(painter, ox + 12.0, oy + 17.0, &t.text_3);
            painter.draw_text(
                "Velt 仪表",
                Rect::new(ox + 21.0, oy + 8.0, 74.0, 18.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_1,
            );
            let temp = metrics.temp_celsius.unwrap_or(53);
            let t_txt = crate::format_text(text_buf, format_args!("{temp}°C"));
            painter.draw_text(
                t_txt,
                Rect::new(ox + w - 64.0, oy + 9.0, 34.0, 16.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                &t.text_3,
            );
            let btn_r = Rect::new(ox + w - 26.0, oy + 8.0, 18.0, 18.0);
            if let Some(slot) = clean_btn_out {
                *slot = Some(btn_r);
            }
            let btn_hover = hover.is_some_and(|(hx, hy)| btn_r.contains(hx, hy));
            painter.fill_rounded_rect(btn_r, 5.0, &if btn_hover { t.accent } else { t.subtle });
            painter.stroke_rounded_rect(btn_r, 5.0, 1.0, &t.border);
            draw_clean_sparkle(
                painter,
                btn_r.x + btn_r.w * 0.5,
                btn_r.y + btn_r.h * 0.5,
                &if btn_hover { t.accent_inv } else { t.text_2 },
            );

            let left_cx = ox + w * 0.28;
            let right_cx = ox + w * 0.72;
            let cy = oy + 66.0;
            painter.draw_arc_gauge(left_cx, cy, 24.0, 3.2, disp_cpu, t.track, cpu_col);
            let cpu_txt = fmt_pill_pct(text_buf, "", cpu, false);
            painter.draw_text(
                cpu_txt,
                Rect::new(left_cx - 24.0, cy - 12.0, 48.0, 18.0),
                FontStyle::BodyMedium,
                TextAlign::Center,
                &t.text_1,
            );
            painter.draw_text(
                "CPU",
                Rect::new(left_cx - 20.0, cy + 5.0, 40.0, 14.0),
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
            if let Some(g) = metrics.gpu_pct {
                let g_txt =
                    fmt_pill_pct(text_buf, "GPU ", g.round().clamp(0.0, 100.0) as u8, false);
                painter.draw_text(
                    g_txt,
                    Rect::new(left_cx - 34.0, oy + 96.0, 68.0, 15.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_3,
                );
            }

            painter.draw_arc_gauge(right_cx, cy, 24.0, 3.2, disp_mem, t.track, mem_col);
            let mem_txt = fmt_pill_pct(text_buf, "", mem, false);
            painter.draw_text(
                mem_txt,
                Rect::new(right_cx - 24.0, cy - 12.0, 48.0, 18.0),
                FontStyle::BodyMedium,
                TextAlign::Center,
                &t.text_1,
            );
            painter.draw_text(
                "内存",
                Rect::new(right_cx - 20.0, cy + 5.0, 40.0, 14.0),
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
            text_buf.clear();
            crate::write_mem_unit(text_buf, metrics.mem_used_bytes, cfg.byte_unit);
            painter.draw_text(
                text_buf,
                Rect::new(right_cx - 38.0, oy + 96.0, 76.0, 15.0),
                FontStyle::SmallMono,
                TextAlign::Center,
                &t.text_3,
            );

            let foot_y = oy + h - 28.0;
            painter.draw_line(ox + 10.0, foot_y, ox + w - 10.0, foot_y, 1.0, &t.border);
            let net = crate::format_text(
                text_buf,
                format_args!(
                    "↓{} · ↑{}",
                    PillRate(metrics.rx_bps, cfg.byte_unit),
                    PillRate(metrics.tx_bps, cfg.byte_unit)
                ),
            );
            painter.draw_text(
                net,
                Rect::new(ox + 10.0, foot_y + 5.0, w - 20.0, 18.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_2,
            );
        }
    }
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
        let (disp_cpu, disp_mem, cpu, mem) = self.smooth_metrics(metrics.cpu_pct, metrics.mem_pct);
        self.pulse_phase = (self.pulse_phase + 0.22) % std::f32::consts::TAU;
        let t = resolve_pill_theme(&self.theme, cfg.surface);
        if self.painter.begin(hwnd, t.panel).is_err() {
            return;
        }
        let ideal = pill_dimensions(cfg, metrics.gpu_pct.is_some(), metrics.disk_pct.is_some());
        let (w, h) = self.painter.viewport_dip();
        self.width = w;
        self.height = h;
        self.clean_btn_rect = None;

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

        draw_floating_pill_widget(
            &self.painter,
            &self.theme,
            Rect::new(0.0, 0.0, w, h),
            cfg,
            metrics,
            disp_cpu,
            disp_mem,
            &mut self.text_buf,
            self.hover,
            Some(&mut self.clean_btn_rect),
        );
        self.painter.end();
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_taskbar_bar_metric(
    painter: &Painter,
    t: &Theme,
    x: f32,
    oy: f32,
    h: f32,
    label: &str,
    val: u8,
    disp_val: f32,
    metric_kind: MetricKind,
    text_buf: &mut String,
) {
    let val_col = crate::components::widgets::threshold_metric_color(t, disp_val, t.text_1);
    let bar_col = crate::components::widgets::threshold_metric_color(
        t,
        disp_val,
        t.metric_color(metric_kind),
    );
    painter.draw_text(
        label,
        Rect::new(x, oy + 5.0, TASKBAR_LABEL_W, 15.0),
        FontStyle::Small,
        TextAlign::Left,
        &t.text_3,
    );
    let pct = fmt_pill_pct(text_buf, "", val, false);
    painter.draw_text(
        pct,
        Rect::new(x + TASKBAR_LABEL_W, oy + 4.0, TASKBAR_PCT_W, 16.0),
        FontStyle::Mono,
        TextAlign::Right,
        &val_col,
    );
    crate::components::widgets::draw_progress_bar(
        painter,
        t,
        Rect::new(x, oy + h - 10.0, TASKBAR_BAR_METRIC_W, 3.0),
        disp_val,
        bar_col,
        1.5,
        0.0,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_taskbar_stack_metric(
    painter: &Painter,
    t: &Theme,
    x: f32,
    oy: f32,
    label: &str,
    raw_pct: f32,
    metric_kind: MetricKind,
    text_buf: &mut String,
) {
    let clamped = raw_pct.clamp(0.0, 100.0);
    let val = clamped.round() as u8;
    let col =
        crate::components::widgets::threshold_metric_color(t, clamped, t.metric_color(metric_kind));
    painter.draw_text(
        label,
        Rect::new(x, oy + 4.0, TASKBAR_STACK_METRIC_W, 14.0),
        FontStyle::Small,
        TextAlign::Left,
        &t.text_3,
    );
    let pct = fmt_pill_pct(text_buf, "", val, false);
    painter.draw_text(
        pct,
        Rect::new(x, oy + 17.0, TASKBAR_STACK_METRIC_W, 15.0),
        FontStyle::Mono,
        TextAlign::Left,
        &col,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_taskbar_net_block(
    painter: &Painter,
    t: &Theme,
    x: f32,
    oy: f32,
    h: f32,
    rx_bps: u64,
    tx_bps: u64,
    byte_unit: velt_core::ByteUnit,
    text_buf: &mut String,
) {
    let row_h = ((h - 8.0) * 0.5).max(12.0);
    let top_y = oy + (h - row_h * 2.0) * 0.5;
    let down = crate::format_text(text_buf, format_args!("↓ {}", PillRate(rx_bps, byte_unit)));
    painter.draw_text(
        down,
        Rect::new(x, top_y, TASKBAR_NET_COL_W, row_h),
        FontStyle::SmallMono,
        TextAlign::Left,
        &t.text_2,
    );
    let up = crate::format_text(text_buf, format_args!("↑ {}", PillRate(tx_bps, byte_unit)));
    painter.draw_text(
        up,
        Rect::new(x, top_y + row_h, TASKBAR_NET_COL_W, row_h),
        FontStyle::SmallMono,
        TextAlign::Left,
        &t.text_3,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_taskbar_dual_scalar(
    painter: &Painter,
    t: &Theme,
    rect: Rect,
    bit: u8,
    cpu: u8,
    mem: u8,
    metrics: PillMetrics,
    text_buf: &mut String,
) {
    let Some((label, val, pct)) =
        scalar_metric_value(bit, cpu, mem, metrics.gpu_pct, metrics.disk_pct)
    else {
        return;
    };
    let col = crate::components::widgets::threshold_metric_color(t, pct, t.text_1);
    painter.draw_text(
        label,
        Rect::new(rect.x, rect.y, TASKBAR_LABEL_W, rect.h),
        FontStyle::Small,
        TextAlign::Left,
        &t.text_3,
    );
    let txt = fmt_pill_pct(text_buf, "", val, false);
    painter.draw_text(
        txt,
        Rect::new(rect.x + TASKBAR_LABEL_W, rect.y, TASKBAR_PCT_W, rect.h),
        FontStyle::SmallMono,
        TextAlign::Right,
        &col,
    );
}

fn draw_taskbar_tray_badge(painter: &Painter, t: &Theme, x: f32, oy: f32, h: f32) {
    let badge = Rect::new(
        x,
        oy + (h - TASKBAR_TRAY_BADGE_W) * 0.5,
        TASKBAR_TRAY_BADGE_W,
        TASKBAR_TRAY_BADGE_W,
    );
    painter.fill_rounded_rect(badge, TASKBAR_TRAY_BADGE_W * 0.5, &t.subtle);
    painter.stroke_rounded_rect(badge, TASKBAR_TRAY_BADGE_W * 0.5, 1.0, &t.border);
    draw_clean_sparkle(
        painter,
        badge.x + badge.w * 0.5,
        badge.y + badge.h * 0.5,
        &t.text_2,
    );
}

/// Renders the taskbar capsule into `rect` without heap allocation.
/// Shared by both the real taskbar window and offscreen visual audit tests.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub fn draw_taskbar_capsule_widget(
    painter: &Painter,
    base_theme: &Theme,
    rect: Rect,
    cfg: &TaskbarDisplayConfig,
    metrics: PillMetrics,
    disp_cpu: f32,
    disp_mem: f32,
    text_buf: &mut String,
    hovered: bool,
) {
    let mode = if cfg.dark_taskbar {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let t = Theme::with_custom_accent(mode, base_theme.accent_color, base_theme.custom_accent_hex);
    let cpu = disp_cpu.round().clamp(0.0, 100.0) as u8;
    let mem = disp_mem.round().clamp(0.0, 100.0) as u8;
    let ox = rect.x;
    let oy = rect.y;
    let w = rect.w;
    let h = rect.h;

    let hover_bg = if cfg.dark_taskbar {
        D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.06,
        }
    } else {
        D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.035,
        }
    };

    let capsule = Rect::new(ox + 0.5, oy + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));
    let radius = if cfg.vertical {
        10.0
    } else {
        (capsule.h * 0.5).min(18.0)
    };
    painter.fill_rounded_rect(capsule, radius, &t.panel);
    if hovered {
        painter.fill_rounded_rect(capsule, radius, &hover_bg);
    }
    painter.stroke_rounded_rect(capsule, radius, 1.0, &t.border_strong);

    if cfg.vertical {
        let mut y = oy + 5.0;
        let mut drawn = 0usize;
        for bit in [METRIC_CPU, METRIC_MEM, METRIC_NET, METRIC_GPU, METRIC_DISK] {
            if !cfg.metrics.has(bit) {
                continue;
            }
            if bit == METRIC_GPU && metrics.gpu_pct.is_none() {
                continue;
            }
            if bit == METRIC_DISK && metrics.disk_pct.is_none() {
                continue;
            }
            if drawn > 0 {
                painter.draw_line(ox + 8.0, y - 3.0, ox + w - 8.0, y - 3.0, 1.0, &t.border);
            }
            if bit == METRIC_NET {
                let dn = crate::format_text(
                    text_buf,
                    format_args!("↓{}", PillRate(metrics.rx_bps, cfg.byte_unit)),
                );
                painter.draw_text(
                    dn,
                    Rect::new(ox + 3.0, y, w - 6.0, 14.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_2,
                );
                let up = crate::format_text(
                    text_buf,
                    format_args!("↑{}", PillRate(metrics.tx_bps, cfg.byte_unit)),
                );
                painter.draw_text(
                    up,
                    Rect::new(ox + 3.0, y + 15.0, w - 6.0, 14.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &t.text_3,
                );
                y += 36.0;
            } else if let Some((label, val, pct)) =
                scalar_metric_value(bit, cpu, mem, metrics.gpu_pct, metrics.disk_pct)
            {
                let col = crate::components::widgets::threshold_metric_color(&t, pct, t.text_1);
                painter.draw_text(
                    label,
                    Rect::new(ox + 3.0, y, w - 6.0, 12.0),
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
                let txt = fmt_pill_pct(text_buf, "", val, false);
                painter.draw_text(
                    txt,
                    Rect::new(ox + 3.0, y + 12.0, w - 6.0, 14.0),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    &col,
                );
                y += 32.0;
            }
            drawn += 1;
        }
        if drawn == 0 {
            draw_velt_four_bars(painter, ox + (w - 10.0) * 0.5, oy + h * 0.5, &t.text_1);
        }
        return;
    }

    let draw_sep = |sx: f32| {
        painter.draw_line(
            sx + 4.5,
            oy + 8.0,
            sx + 4.5,
            oy + (h - 8.0).max(9.0),
            1.0,
            &t.border_strong,
        );
    };

    match cfg.layout_mode {
        TaskbarLayoutMode::CompactSingle => {
            let badge_r = Rect::new(
                ox + TASKBAR_PAD_LEFT,
                oy + (h - TASKBAR_BRAND_BADGE_W) * 0.5,
                TASKBAR_BRAND_BADGE_W,
                TASKBAR_BRAND_BADGE_W,
            );
            painter.fill_rounded_rect(badge_r, TASKBAR_BRAND_BADGE_W * 0.5, &t.subtle);
            draw_velt_four_bars(painter, badge_r.x + 4.2, badge_r.y + 9.0, &t.text_1);

            let (segs, count) = taskbar_compact_segments(
                cfg.metrics,
                metrics.gpu_pct.is_some(),
                metrics.disk_pct.is_some(),
            );
            if count == 0 {
                painter.draw_text(
                    "Velt",
                    Rect::new(badge_r.x + badge_r.w + 6.0, oy, 32.0, h),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_2,
                );
                if cfg.show_tray_preview {
                    let sx = ox + 68.0;
                    draw_sep(sx);
                    draw_taskbar_tray_badge(painter, &t, sx + TASKBAR_SEP_W, oy, h);
                }
                return;
            }

            painter.draw_line(
                ox + TASKBAR_PAD_LEFT + TASKBAR_BRAND_BADGE_W + 4.5,
                oy + 8.0,
                ox + TASKBAR_PAD_LEFT + TASKBAR_BRAND_BADGE_W + 4.5,
                oy + (h - 8.0).max(9.0),
                1.0,
                &t.border_strong,
            );

            let mut x = ox + TASKBAR_LEADING_W;
            for (idx, seg) in segs.into_iter().take(count).flatten().enumerate() {
                if idx > 0 {
                    draw_sep(x);
                    x += TASKBAR_SEP_W;
                }
                match seg {
                    TaskbarSegmentKind::Cpu => draw_taskbar_bar_metric(
                        painter,
                        &t,
                        x,
                        oy,
                        h,
                        "CPU",
                        cpu,
                        disp_cpu,
                        MetricKind::Cpu,
                        text_buf,
                    ),
                    TaskbarSegmentKind::Mem => draw_taskbar_bar_metric(
                        painter,
                        &t,
                        x,
                        oy,
                        h,
                        "MEM",
                        mem,
                        disp_mem,
                        MetricKind::Memory,
                        text_buf,
                    ),
                    TaskbarSegmentKind::Net => draw_taskbar_net_block(
                        painter,
                        &t,
                        x,
                        oy,
                        h,
                        metrics.rx_bps,
                        metrics.tx_bps,
                        cfg.byte_unit,
                        text_buf,
                    ),
                    TaskbarSegmentKind::Gpu => {
                        if let Some(g) = metrics.gpu_pct {
                            draw_taskbar_stack_metric(
                                painter,
                                &t,
                                x,
                                oy,
                                "GPU",
                                g,
                                MetricKind::Gpu,
                                text_buf,
                            );
                        }
                    }
                    TaskbarSegmentKind::Disk => {
                        if let Some(d) = metrics.disk_pct {
                            draw_taskbar_stack_metric(
                                painter,
                                &t,
                                x,
                                oy,
                                "DSK",
                                d,
                                MetricKind::Disk,
                                text_buf,
                            );
                        }
                    }
                }
                x += seg.width();
            }
            if cfg.show_tray_preview {
                draw_sep(x);
                draw_taskbar_tray_badge(painter, &t, x + TASKBAR_SEP_W, oy, h);
            }
        }
        TaskbarLayoutMode::DualRow => {
            draw_velt_four_bars(painter, ox + 9.0, oy + h * 0.5, &t.text_1);

            let (cols, count) = taskbar_columns(
                cfg.metrics,
                metrics.gpu_pct.is_some(),
                metrics.disk_pct.is_some(),
            );
            if count == 0 {
                painter.draw_text(
                    "Velt",
                    Rect::new(ox + 26.0, oy, 36.0, h),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_2,
                );
                if cfg.show_tray_preview {
                    let sx = ox + 68.0;
                    draw_sep(sx);
                    draw_taskbar_tray_badge(painter, &t, sx + TASKBAR_SEP_W, oy, h);
                }
                return;
            }

            painter.draw_line(
                ox + 23.5,
                oy + 8.0,
                ox + 23.5,
                oy + (h - 8.0).max(9.0),
                1.0,
                &t.border_strong,
            );

            let row_h = ((h - 8.0) * 0.5).max(12.0);
            let top_y = oy + (h - row_h * 2.0) * 0.5;
            let bot_y = top_y + row_h;
            let mut x = ox + TASKBAR_DUAL_LEADING_W;
            for (idx, col) in cols.into_iter().take(count).flatten().enumerate() {
                if idx > 0 {
                    draw_sep(x);
                    x += TASKBAR_SEP_W;
                }
                let cw = col.width();
                match col {
                    TaskbarColumn::Pair(top_bit, bot_bit) => {
                        if let Some(bot) = bot_bit {
                            draw_taskbar_dual_scalar(
                                painter,
                                &t,
                                Rect::new(x, top_y, cw, row_h),
                                top_bit,
                                cpu,
                                mem,
                                metrics,
                                text_buf,
                            );
                            draw_taskbar_dual_scalar(
                                painter,
                                &t,
                                Rect::new(x, bot_y, cw, row_h),
                                bot,
                                cpu,
                                mem,
                                metrics,
                                text_buf,
                            );
                        } else {
                            draw_taskbar_dual_scalar(
                                painter,
                                &t,
                                Rect::new(x, oy + (h - 15.0) * 0.5, cw, 15.0),
                                top_bit,
                                cpu,
                                mem,
                                metrics,
                                text_buf,
                            );
                        }
                    }
                    TaskbarColumn::Net => draw_taskbar_net_block(
                        painter,
                        &t,
                        x,
                        oy,
                        h,
                        metrics.rx_bps,
                        metrics.tx_bps,
                        cfg.byte_unit,
                        text_buf,
                    ),
                }
                x += cw;
            }
            if cfg.show_tray_preview {
                draw_sep(x);
                draw_taskbar_tray_badge(painter, &t, x + TASKBAR_SEP_W, oy, h);
            }
        }
        TaskbarLayoutMode::SplitDual => {
            let badge_r = Rect::new(
                ox + TASKBAR_PAD_LEFT,
                oy + (h - TASKBAR_BRAND_BADGE_W) * 0.5,
                TASKBAR_BRAND_BADGE_W,
                TASKBAR_BRAND_BADGE_W,
            );
            painter.fill_rounded_rect(badge_r, TASKBAR_BRAND_BADGE_W * 0.5, &t.subtle);
            draw_velt_four_bars(painter, badge_r.x + 4.2, badge_r.y + 9.0, &t.text_1);

            let (segs, count) = taskbar_compact_segments(
                cfg.metrics,
                metrics.gpu_pct.is_some(),
                metrics.disk_pct.is_some(),
            );
            if count == 0 {
                painter.draw_text(
                    "Velt",
                    Rect::new(badge_r.x + badge_r.w + 6.0, oy, 32.0, h),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_2,
                );
                if cfg.show_tray_preview {
                    let sx = ox + 68.0;
                    draw_sep(sx);
                    draw_taskbar_tray_badge(painter, &t, sx + TASKBAR_SEP_W, oy, h);
                }
                return;
            }

            painter.draw_line(
                ox + TASKBAR_PAD_LEFT + TASKBAR_BRAND_BADGE_W + 4.5,
                oy + 8.0,
                ox + TASKBAR_PAD_LEFT + TASKBAR_BRAND_BADGE_W + 4.5,
                oy + (h - 8.0).max(9.0),
                1.0,
                &t.border_strong,
            );

            let mut x = ox + TASKBAR_LEADING_W;
            let mut scalar_drawn = 0usize;
            let mut has_net = false;
            for seg in segs.into_iter().take(count).flatten() {
                if seg == TaskbarSegmentKind::Net {
                    has_net = true;
                    continue;
                }
                if scalar_drawn > 0 {
                    draw_sep(x);
                    x += TASKBAR_SEP_W;
                }
                match seg {
                    TaskbarSegmentKind::Cpu => draw_taskbar_bar_metric(
                        painter,
                        &t,
                        x,
                        oy,
                        h,
                        "CPU",
                        cpu,
                        disp_cpu,
                        MetricKind::Cpu,
                        text_buf,
                    ),
                    TaskbarSegmentKind::Mem => draw_taskbar_bar_metric(
                        painter,
                        &t,
                        x,
                        oy,
                        h,
                        "MEM",
                        mem,
                        disp_mem,
                        MetricKind::Memory,
                        text_buf,
                    ),
                    TaskbarSegmentKind::Gpu => {
                        if let Some(g) = metrics.gpu_pct {
                            draw_taskbar_stack_metric(
                                painter,
                                &t,
                                x,
                                oy,
                                "GPU",
                                g,
                                MetricKind::Gpu,
                                text_buf,
                            );
                        }
                    }
                    TaskbarSegmentKind::Disk => {
                        if let Some(d) = metrics.disk_pct {
                            draw_taskbar_stack_metric(
                                painter,
                                &t,
                                x,
                                oy,
                                "DSK",
                                d,
                                MetricKind::Disk,
                                text_buf,
                            );
                        }
                    }
                    TaskbarSegmentKind::Net => {}
                }
                x += seg.width();
                scalar_drawn += 1;
            }

            if has_net {
                if scalar_drawn > 0 {
                    x += TASKBAR_SPLIT_GAP;
                }
                let pod_w = TASKBAR_NET_COL_W + TASKBAR_SPLIT_POD_PAD_X * 2.0;
                let pod_h = (h - 8.0).max(24.0);
                let pod_y = oy + (h - pod_h) * 0.5;
                let pod_r = Rect::new(x, pod_y, pod_w, pod_h);
                painter.fill_rounded_rect(pod_r, pod_h * 0.5, &t.subtle);
                painter.stroke_rounded_rect(pod_r, pod_h * 0.5, 1.0, &t.border);
                draw_taskbar_net_block(
                    painter,
                    &t,
                    x + TASKBAR_SPLIT_POD_PAD_X,
                    oy,
                    h,
                    metrics.rx_bps,
                    metrics.tx_bps,
                    cfg.byte_unit,
                    text_buf,
                );
                x += pod_w;
            }

            if cfg.show_tray_preview {
                x += TASKBAR_SPLIT_GAP;
                draw_taskbar_tray_badge(painter, &t, x, oy, h);
            }
        }
    }
}

impl FloatingPillView {
    /// Renders a rounded taskbar capsule adapted to the Windows taskbar light/dark theme.
    pub fn paint_taskbar(&mut self, hwnd: HWND, cfg: &TaskbarDisplayConfig, metrics: PillMetrics) {
        let (disp_cpu, disp_mem, cpu, mem) = self.smooth_metrics(metrics.cpu_pct, metrics.mem_pct);
        let bg = if cfg.dark_taskbar {
            D2D1_COLOR_F {
                r: 0.11,
                g: 0.11,
                b: 0.11,
                a: 1.0,
            }
        } else {
            D2D1_COLOR_F {
                r: 0.953,
                g: 0.953,
                b: 0.953,
                a: 1.0,
            }
        };

        if self.painter.begin(hwnd, bg).is_err() {
            return;
        }
        let ideal = taskbar_dimensions(cfg, metrics.gpu_pct.is_some(), metrics.disk_pct.is_some());
        let (w, h) = self.painter.viewport_dip();
        self.width = w;
        self.height = h;
        self.clean_btn_rect = None;

        if w + 0.5 < ideal.0 || h + 0.5 < ideal.1 {
            let mode = if cfg.dark_taskbar {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            let t = Theme::with_custom_accent(
                mode,
                self.theme.accent_color,
                self.theme.custom_accent_hex,
            );
            let capsule = Rect::new(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));
            let radius = if cfg.vertical {
                10.0
            } else {
                (capsule.h * 0.5).min(18.0)
            };
            self.painter.fill_rounded_rect(capsule, radius, &t.panel);
            self.painter
                .stroke_rounded_rect(capsule, radius, 1.0, &t.border_strong);
            self.paint_constrained(
                cfg.metrics,
                cfg.byte_unit,
                cfg.vertical,
                metrics,
                cpu,
                mem,
                t.text_1,
            );
            self.painter.end();
            return;
        }

        draw_taskbar_capsule_widget(
            &self.painter,
            &self.theme,
            Rect::new(0.0, 0.0, w, h),
            cfg,
            metrics,
            disp_cpu,
            disp_mem,
            &mut self.text_buf,
            self.hover.is_some(),
        );
        self.painter.end();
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
        // Default DualRow: CPU + MEM + NET => 2 columns: Pair(CPU, MEM) + Net
        let dual_default = TaskbarDisplayConfig {
            layout_mode: TaskbarLayoutMode::DualRow,
            ..Default::default()
        };
        let (cols, n) = taskbar_columns(MonitorMetrics::DEFAULT_TASKBAR, true, true);
        assert_eq!(n, 2);
        assert_eq!(
            cols[0],
            Some(TaskbarColumn::Pair(METRIC_CPU, Some(METRIC_MEM)))
        );
        assert_eq!(cols[1], Some(TaskbarColumn::Net));
        let default_w = taskbar_dimensions(&dual_default, true, true).0;
        assert_eq!(
            default_w,
            TASKBAR_DUAL_LEADING_W
                + TASKBAR_PAIR_COL_W
                + TASKBAR_SEP_W
                + TASKBAR_NET_COL_W
                + TASKBAR_PAD_RIGHT
        );

        // All 5 metrics => 3 columns: Pair(CPU, MEM), Pair(GPU, DISK), Net
        let all_cfg = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_ALL_MASK),
            layout_mode: TaskbarLayoutMode::DualRow,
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
            layout_mode: TaskbarLayoutMode::DualRow,
            ..Default::default()
        };
        let (one_cols, one_n) = taskbar_columns(cpu_only.metrics, true, true);
        assert_eq!(one_n, 1);
        assert_eq!(one_cols[0], Some(TaskbarColumn::Pair(METRIC_CPU, None)));
        assert_eq!(
            taskbar_dimensions(&cpu_only, true, true),
            (
                TASKBAR_DUAL_LEADING_W + TASKBAR_PAIR_COL_W + TASKBAR_PAD_RIGHT,
                TASKBAR_BAND_H
            )
        );

        // Net only => 1 net column
        let net_only = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_NET),
            layout_mode: TaskbarLayoutMode::DualRow,
            ..Default::default()
        };
        assert_eq!(
            taskbar_dimensions(&net_only, true, true),
            (
                TASKBAR_DUAL_LEADING_W + TASKBAR_NET_COL_W + TASKBAR_PAD_RIGHT,
                TASKBAR_BAND_H
            )
        );

        // Vertical taskbar stays narrow and grows vertically
        let vert_cfg = TaskbarDisplayConfig {
            vertical: true,
            ..all_cfg
        };
        let (vw, vh) = taskbar_dimensions(&vert_cfg, true, true);
        assert_eq!(vw, TASKBAR_VERTICAL_W);
        assert!(vh > vw);
    }

    #[test]
    fn taskbar_all_modes_pack_exact_widths_with_zero_unused_whitespace() {
        // Default mode is CompactSingle (minimalist capsule)
        let default_cfg = TaskbarDisplayConfig::default();
        assert_eq!(default_cfg.layout_mode, TaskbarLayoutMode::CompactSingle);

        // CompactSingle default (CPU + MEM + NET): exact sum of leading + 3 segments + 2 seps + pad_r
        let (w_def, h_def) = taskbar_dimensions(&default_cfg, true, true);
        assert_eq!(h_def, TASKBAR_BAND_H);
        assert_eq!(
            w_def,
            TASKBAR_LEADING_W
                + TASKBAR_BAR_METRIC_W * 2.0
                + TASKBAR_NET_COL_W
                + TASKBAR_SEP_W * 2.0
                + TASKBAR_PAD_RIGHT
        );

        // CompactSingle full (CPU + MEM + NET + GPU + DISK) + tray preview
        let full_cfg = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_ALL_MASK),
            layout_mode: TaskbarLayoutMode::CompactSingle,
            show_tray_preview: true,
            ..Default::default()
        };
        let (w_full, h_full) = taskbar_dimensions(&full_cfg, true, true);
        assert_eq!(h_full, TASKBAR_BAND_H);
        assert_eq!(
            w_full,
            TASKBAR_LEADING_W
                + TASKBAR_BAR_METRIC_W * 2.0
                + TASKBAR_NET_COL_W
                + TASKBAR_STACK_METRIC_W * 2.0
                + TASKBAR_SEP_W * 4.0
                + TASKBAR_SEP_W
                + TASKBAR_TRAY_BADGE_W
                + TASKBAR_PAD_RIGHT
        );

        // SplitDual (CPU + MEM + NET): scalar zone + split gap + net inset pod + right pad
        let split_cfg = TaskbarDisplayConfig {
            metrics: MonitorMetrics::DEFAULT_TASKBAR,
            layout_mode: TaskbarLayoutMode::SplitDual,
            ..Default::default()
        };
        let (w_split, h_split) = taskbar_dimensions(&split_cfg, true, true);
        assert_eq!(h_split, TASKBAR_BAND_H);
        assert_eq!(
            w_split,
            TASKBAR_LEADING_W
                + TASKBAR_BAR_METRIC_W * 2.0
                + TASKBAR_SEP_W
                + TASKBAR_SPLIT_GAP
                + (TASKBAR_NET_COL_W + TASKBAR_SPLIT_POD_PAD_X * 2.0)
                + 8.0
        );

        // SplitDual CPU-only collapses net zone completely (no empty pod whitespace)
        let split_cpu = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_CPU),
            layout_mode: TaskbarLayoutMode::SplitDual,
            ..Default::default()
        };
        let (w_split_cpu, _) = taskbar_dimensions(&split_cpu, true, true);
        assert_eq!(
            w_split_cpu,
            TASKBAR_LEADING_W + TASKBAR_BAR_METRIC_W + TASKBAR_PAD_RIGHT
        );

        // SplitDual NET-only collapses scalar zone completely (no negative or extra gap)
        let split_net = TaskbarDisplayConfig {
            metrics: MonitorMetrics::from_bits(METRIC_NET),
            layout_mode: TaskbarLayoutMode::SplitDual,
            ..Default::default()
        };
        let (w_split_net, _) = taskbar_dimensions(&split_net, true, true);
        assert_eq!(
            w_split_net,
            TASKBAR_LEADING_W + (TASKBAR_NET_COL_W + TASKBAR_SPLIT_POD_PAD_X * 2.0) + 8.0
        );

        // Empty metrics stays compact across all 3 horizontal modes
        for mode in [
            TaskbarLayoutMode::CompactSingle,
            TaskbarLayoutMode::DualRow,
            TaskbarLayoutMode::SplitDual,
        ] {
            let empty_cfg = TaskbarDisplayConfig {
                metrics: MonitorMetrics::from_bits(0),
                layout_mode: mode,
                ..Default::default()
            };
            let (ew, eh) = taskbar_dimensions(&empty_cfg, true, true);
            assert_eq!((ew, eh), (68.0, TASKBAR_BAND_H));
        }
    }

    #[test]
    fn taskbar_capsule_labels_and_values_never_truncate_across_dpis() {
        for dpi in [96_u32, 120, 144, 192] {
            let painter = Painter::new(dpi, 100).expect("painter init");
            for label in ["CPU", "MEM", "GPU", "DSK"] {
                let w = painter.measure_text_width(label, FontStyle::Small);
                assert!(
                    w <= TASKBAR_LABEL_W,
                    "label '{label}' width {w:.2} exceeds TASKBAR_LABEL_W ({TASKBAR_LABEL_W}) at {dpi} DPI"
                );
                assert!(
                    w <= TASKBAR_STACK_METRIC_W,
                    "label '{label}' width {w:.2} exceeds TASKBAR_STACK_METRIC_W ({TASKBAR_STACK_METRIC_W}) at {dpi} DPI"
                );
            }
            for pct in ["0%", "8%", "61%", "99%", "100%"] {
                let w_mono = painter.measure_text_width(pct, FontStyle::Mono);
                let w_small = painter.measure_text_width(pct, FontStyle::SmallMono);
                assert!(
                    w_mono <= TASKBAR_PCT_W,
                    "pct '{pct}' Mono width {w_mono:.2} exceeds TASKBAR_PCT_W ({TASKBAR_PCT_W}) at {dpi} DPI"
                );
                assert!(
                    w_small <= TASKBAR_PCT_W,
                    "pct '{pct}' SmallMono width {w_small:.2} exceeds TASKBAR_PCT_W ({TASKBAR_PCT_W}) at {dpi} DPI"
                );
                assert!(
                    w_mono <= TASKBAR_STACK_METRIC_W,
                    "pct '{pct}' Mono width {w_mono:.2} exceeds TASKBAR_STACK_METRIC_W ({TASKBAR_STACK_METRIC_W}) at {dpi} DPI"
                );
            }
            for rate in [
                "↓ 0B",
                "↑ 2K",
                "↓ 1.8M",
                "↑ 236K",
                "↓ 999MB",
                "↓ 999.9Mi",
                "↑ 999.9Mi",
            ] {
                let w = painter.measure_text_width(rate, FontStyle::SmallMono);
                assert!(
                    w <= TASKBAR_NET_COL_W,
                    "rate '{rate}' width {w:.2} exceeds TASKBAR_NET_COL_W ({TASKBAR_NET_COL_W}) at {dpi} DPI"
                );
            }
            const {
                assert!(TASKBAR_LABEL_W + TASKBAR_PCT_W <= TASKBAR_BAR_METRIC_W);
                assert!(TASKBAR_LABEL_W + TASKBAR_PCT_W <= TASKBAR_PAIR_COL_W);
            }
        }
    }
}
