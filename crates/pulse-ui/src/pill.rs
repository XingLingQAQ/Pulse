use windows::Win32::Foundation::HWND;

use crate::painter::{FontStyle, Painter, Rect, RenderPreference, TextAlign};
use crate::theme::Theme;

pub const PILL_LOGICAL_W: f32 = 296.0;
pub const PILL_LOGICAL_W_GPU: f32 = 360.0;
pub const PILL_LOGICAL_H: f32 = 32.0;

pub struct FloatingPillView {
    painter: Painter,
    pub theme: Theme,
    pub width: f32,
    pub height: f32,
}

impl FloatingPillView {
    pub fn new(dpi: u32, theme: Theme) -> windows_core::Result<Self> {
        Ok(Self {
            painter: Painter::new(dpi)?,
            theme,
            width: PILL_LOGICAL_W,
            height: PILL_LOGICAL_H,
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

    pub fn paint(
        &mut self,
        hwnd: HWND,
        cpu_pct: f32,
        mem_pct: f32,
        rx_bps: u64,
        tx_bps: u64,
        gpu_pct: Option<f32>,
    ) {
        let t = self.theme;
        if self.painter.begin(hwnd, t.surface).is_err() {
            return;
        }
        let w = if gpu_pct.is_some() {
            PILL_LOGICAL_W_GPU
        } else {
            PILL_LOGICAL_W
        };
        self.width = w;
        let h = self.height;
        let r = Rect::new(0.5, 0.5, w - 1.0, h - 1.0);
        self.painter.fill_rounded_rect(r, 8.0, t.panel);
        self.painter.stroke_rounded_rect(r, 8.0, 1.0, t.border);

        let dot_color = if cpu_pct >= 85.0 || mem_pct >= 85.0 {
            t.danger
        } else {
            t.ink
        };
        self.painter.fill_circle(13.0, h * 0.5, 3.0, dot_color);

        let text = format_pill_metrics(cpu_pct, mem_pct, rx_bps, tx_bps, gpu_pct);
        self.painter.draw_text(
            &text,
            Rect::new(22.0, 0.0, w - 30.0, h),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.end();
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

pub fn format_pill_metrics(
    cpu_pct: f32,
    mem_pct: f32,
    rx_bps: u64,
    tx_bps: u64,
    gpu_pct: Option<f32>,
) -> String {
    let cpu = cpu_pct.round().clamp(0.0, 100.0) as u8;
    let mem = mem_pct.round().clamp(0.0, 100.0) as u8;
    let rx = format_pill_rate(rx_bps);
    let tx = format_pill_rate(tx_bps);
    match gpu_pct {
        Some(g) => {
            let gpu = g.round().clamp(0.0, 100.0) as u8;
            format!("CPU {cpu:>2}% · MEM {mem:>2}% · ↓{rx} ↑{tx} · GPU {gpu:>2}%")
        }
        None => format!("CPU {cpu:>2}% · MEM {mem:>2}% · ↓{rx} ↑{tx}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_pill_metrics_formats_compact_single_line() {
        let s = format_pill_metrics(14.2, 58.4, 1_258_291, 86_016, None);
        assert_eq!(s, "CPU 14% · MEM 58% · ↓1.2M ↑84K");
        let with_gpu = format_pill_metrics(8.0, 42.0, 512, 2048, Some(23.6));
        assert_eq!(with_gpu, "CPU  8% · MEM 42% · ↓512B ↑2K · GPU 24%");
    }
}
