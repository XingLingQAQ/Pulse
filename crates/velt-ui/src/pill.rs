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
            layout_mode: TaskbarLayoutMode::DualRow,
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

    if cfg.layout_mode == TaskbarLayoutMode::CompactSingle {
        let show_gpu = cfg.metrics.has(METRIC_GPU) && has_gpu_sample;
        let show_disk = cfg.metrics.has(METRIC_DISK) && has_disk_sample;
        let mut w = 22.0;
        let mut segs = 0;
        for (on, seg_w) in [
            (cfg.metrics.has(METRIC_CPU), 58.0),
            (cfg.metrics.has(METRIC_MEM), 58.0),
            (cfg.metrics.has(METRIC_NET), 96.0),
            (show_gpu, 56.0),
            (show_disk, 56.0),
        ] {
            if on {
                w += seg_w;
                segs += 1;
            }
        }
        if segs == 0 {
            w = 56.0;
        } else {
            w += (segs - 1) as f32 * 8.0;
        }
        return (w, 30.0);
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

    /// Renders a rounded taskbar capsule adapted to the Windows taskbar light/dark theme.
    pub fn paint_taskbar(&mut self, hwnd: HWND, cfg: &TaskbarDisplayConfig, metrics: PillMetrics) {
        let (_disp_cpu, _disp_mem, cpu, mem) =
            self.smooth_metrics(metrics.cpu_pct, metrics.mem_pct);
        let theme_ref = if cfg.dark_taskbar {
            Theme::dark()
        } else {
            Theme::light()
        };
        let (bg, capsule_bg, hover_bg, border_col, text_primary, text_secondary) =
            if cfg.dark_taskbar {
                (
                    D2D1_COLOR_F {
                        r: 0.11,
                        g: 0.11,
                        b: 0.11,
                        a: 1.0,
                    },
                    theme_ref.panel,
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.06,
                    },
                    theme_ref.border_strong,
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
                )
            } else {
                (
                    D2D1_COLOR_F {
                        r: 0.953,
                        g: 0.953,
                        b: 0.953,
                        a: 1.0,
                    },
                    theme_ref.panel,
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.04,
                    },
                    theme_ref.border_strong,
                    D2D1_COLOR_F {
                        r: 0.10,
                        g: 0.10,
                        b: 0.10,
                        a: 1.0,
                    },
                    D2D1_COLOR_F {
                        r: 0.40,
                        g: 0.40,
                        b: 0.40,
                        a: 1.0,
                    },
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

        // Rounded capsule background + crisp refined border
        let capsule = Rect::new(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));
        let radius = if cfg.vertical {
            10.0
        } else {
            (capsule.h * 0.5).min(18.0)
        };
        self.painter.fill_rounded_rect(capsule, radius, &capsule_bg);
        if self.hover.is_some() {
            self.painter.fill_rounded_rect(capsule, radius, &hover_bg);
        }
        self.painter
            .stroke_rounded_rect(capsule, radius, 1.0, &border_col);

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

        if !cfg.vertical && cfg.layout_mode == TaskbarLayoutMode::CompactSingle {
            let show_gpu = cfg.metrics.has(METRIC_GPU) && metrics.gpu_pct.is_some();
            let show_disk = cfg.metrics.has(METRIC_DISK) && metrics.disk_pct.is_some();
            let mut x = 11.0_f32;
            let mut drawn = 0usize;
            let div_col = theme_ref.border;
            let draw_div = |painter: &crate::painter::Painter, cx: &mut f32, count: usize| {
                if count > 0 {
                    painter.draw_line(*cx + 3.5, 8.0, *cx + 3.5, (h - 8.0).max(9.0), 1.0, &div_col);
                    *cx += 8.0;
                }
            };
            for (bit, enabled, seg_w) in [
                (METRIC_CPU, cfg.metrics.has(METRIC_CPU), 58.0_f32),
                (METRIC_MEM, cfg.metrics.has(METRIC_MEM), 58.0_f32),
                (METRIC_NET, cfg.metrics.has(METRIC_NET), 96.0_f32),
                (METRIC_GPU, show_gpu, 56.0_f32),
                (METRIC_DISK, show_disk, 56.0_f32),
            ] {
                if !enabled {
                    continue;
                }
                draw_div(&self.painter, &mut x, drawn);
                if bit == METRIC_NET {
                    let row_h = ((h - 4.0) * 0.5).max(11.0);
                    let top_y = (h - row_h * 2.0) * 0.5;
                    let up = crate::format_text(
                        &mut self.text_buf,
                        format_args!("↑{}", PillRate(metrics.tx_bps, cfg.byte_unit)),
                    );
                    self.painter.draw_text(
                        up,
                        Rect::new(x, top_y, seg_w, row_h),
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
                        Rect::new(x, top_y + row_h, seg_w, row_h),
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        &text_primary,
                    );
                } else if let Some((label, val, pct)) =
                    scalar_metric_value(bit, cpu, mem, metrics.gpu_pct, metrics.disk_pct)
                {
                    let dot_col = status_dot_color(&theme_ref, pct, pct);
                    let val_col = crate::components::widgets::threshold_metric_color(
                        &theme_ref,
                        pct,
                        text_primary,
                    );
                    self.painter.fill_circle(x + 3.0, h * 0.5, 2.4, &dot_col);
                    self.painter.draw_text(
                        label,
                        Rect::new(x + 8.0, 0.0, 22.0, h),
                        FontStyle::Small,
                        TextAlign::Left,
                        &text_secondary,
                    );
                    let txt = fmt_pill_pct(&mut self.text_buf, "", val, true);
                    self.painter.draw_text(
                        txt,
                        Rect::new(x + 28.0, 0.0, seg_w - 28.0, h),
                        FontStyle::SmallMono,
                        TextAlign::Right,
                        &val_col,
                    );
                }
                x += seg_w;
                drawn += 1;
            }
            if drawn == 0 {
                self.painter.draw_text(
                    "Velt",
                    Rect::new(0.0, 0.0, w, h),
                    FontStyle::Small,
                    TextAlign::Center,
                    &text_secondary,
                );
            }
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
