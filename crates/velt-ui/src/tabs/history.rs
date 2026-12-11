//! History telemetry panel rendered inside Performance > History.

use crate::painter::{ChartColors, FontStyle, Rect, TextAlign, UiGlyph};
use crate::theme::{MetricKind, ThemeMode};
use crate::*;
use velt_core::{
    format_unix_local, format_unix_local_into, local_utc_offset_secs, now_unix_secs,
    summarize_history,
};
use velt_state::{
    AppState, HEATMAP_DAYS, HOURS_PER_DAY, HistoryAnomalyKind as AnomalyKind, build_30d_heatmap,
    detect_anomalies,
};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

fn history_fraction(timestamp: u64, range: (u64, u64)) -> f32 {
    (timestamp.saturating_sub(range.0) as f64 / range.1.saturating_sub(range.0).max(1) as f64)
        .clamp(0.0, 1.0) as f32
}

impl VeltUi {
    pub(crate) fn history_index_at(&self, x: f32) -> Option<usize> {
        let range = self.history_display_range?;
        let points = self
            .history_points
            .get(self.history_start..self.history_end)?;
        if points.is_empty() {
            return None;
        }
        let norm = ((x - self.history_plot.x) / self.history_plot.w.max(1.0)).clamp(0.0, 1.0);
        let timestamp =
            range.0 + (range.1.saturating_sub(range.0) as f64 * f64::from(norm)).round() as u64;
        let next = points.partition_point(|p| p.timestamp_secs < timestamp);
        Some(if next == 0 {
            0
        } else if next == points.len()
            || timestamp.abs_diff(points[next - 1].timestamp_secs)
                <= timestamp.abs_diff(points[next].timestamp_secs)
        {
            next - 1
        } else {
            next
        })
    }

    pub fn zoom_history_at(&mut self, cursor_x: f32, wheel_steps: f32) -> bool {
        if wheel_steps == 0.0 {
            return false;
        }
        let now = now_unix_secs();
        let default_span = if self.history_window_7d {
            SEVEN_DAYS_SECS
        } else {
            ONE_DAY_SECS
        };
        let (cur_start, cur_end) = self
            .history_zoom_range
            .or(self.history_display_range)
            .unwrap_or_else(|| (now.saturating_sub(default_span), now));
        let cur_span = cur_end.saturating_sub(cur_start).max(1);
        let norm = if self.history_plot.w > 0.0 {
            ((cursor_x - self.history_plot.x) / self.history_plot.w).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let anchor = cur_start + (cur_span as f64 * f64::from(norm)).round() as u64;
        let steps = f64::from(wheel_steps.abs()).min(3.0);
        let scale = if wheel_steps > 0.0 {
            0.75_f64.powf(steps)
        } else {
            1.33_f64.powf(steps)
        };
        let new_span = ((cur_span as f64 * scale).round() as u64).clamp(300, default_span);
        if new_span >= default_span {
            if self.history_zoom_range.take().is_some() {
                self.history_cache_key = None;
                self.history_pinned_idx = None;
                return true;
            }
            return false;
        }
        let left = (new_span as f64 * f64::from(norm)).round() as u64;
        let mut new_start = anchor.saturating_sub(left);
        let mut new_end = new_start.saturating_add(new_span);
        if new_end > now {
            new_end = now;
            new_start = new_end.saturating_sub(new_span);
        }
        let min_start = now.saturating_sub(default_span);
        if new_start < min_start {
            new_start = min_start;
            new_end = (new_start + new_span).min(now);
        }
        self.history_zoom_range = Some((new_start, new_end));
        self.history_pinned_idx = None;
        self.history_cache_key = None;
        true
    }

    pub(crate) fn draw_history_panel(&mut self, right_r: Rect, px: f32, pw: f32, state: &AppState) {
        let overlay_open = self.any_overlay_open();
        let panel_clip = right_r;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(right_r);

        match self.history_view_mode {
            HistoryViewMode::System => {
                self.draw_history_unified(right_r, px, pw, overlay_open, state);
            }
            HistoryViewMode::Heatmap30d => {
                self.draw_history_subview_header(right_r, px, pw, "30 天热力图", overlay_open);
                self.draw_history_heatmap(right_r, px, pw, overlay_open);
            }
            HistoryViewMode::ProcessWatch => {
                self.draw_history_subview_header(right_r, px, pw, "进程观察详情", overlay_open);
                self.draw_history_watch(right_r, px, pw, overlay_open, state);
            }
        }
        drop(_clip);
        self.clip_regions_since(hit_start, dbl_start, rclick_start, panel_clip);
    }

    fn draw_history_subview_header(
        &mut self,
        right_r: Rect,
        px: f32,
        pw: f32,
        title: &str,
        _overlay_open: bool,
    ) {
        let t = self.theme;
        self.painter.draw_text(
            title,
            Rect::new(px, right_r.y + 18.0, (pw - 96.0).max(120.0), 24.0),
            FontStyle::Brand,
            TextAlign::Left,
            &t.text_1,
        );
        self.draw_outline_btn(
            Rect::new((px + pw - 86.0).round(), right_r.y + 18.0, 86.0, 26.0),
            "← 返回总览",
            false,
            false,
            UiAction::SetHistoryViewMode(HistoryViewMode::System),
        );
    }

    #[inline(never)]
    fn draw_history_unified(
        &mut self,
        right_r: Rect,
        px: f32,
        pw: f32,
        overlay_open: bool,
        state: &AppState,
    ) {
        let t = self.theme;
        let narrow = pw < 520.0;
        let header_h = if narrow { 86.0 } else { 56.0 };
        let chart_card_h = 212.0;
        let heatmap_card_h = 214.0;
        let watch_programs = &state.process_watch.programs;
        let watch_rows_h = if watch_programs.is_empty() {
            52.0
        } else {
            watch_programs.len() as f32 * 40.0
        };
        let watch_card_h = 40.0 + watch_rows_h + 6.0;
        let total_content_h = 16.0
            + header_h
            + 12.0
            + chart_card_h
            + 14.0
            + heatmap_card_h
            + 14.0
            + watch_card_h
            + 20.0;

        let viewport = right_r;
        self.list_scroll.viewport = viewport;
        self.list_scroll.content_h = total_content_h.max(viewport.h);
        self.clamp_list_scroll(viewport.h, self.list_scroll.content_h);
        let y0 = (right_r.y + 16.0 - self.list_scroll.offset).round();

        // 1. Header: title + subtitle on left; [回到最新] + [24 小时 | 7 天] + ZoomOut + ZoomIn on right
        let btn_sz = 26.0;
        let ctrl_y = if narrow { y0 + 50.0 } else { y0 + 2.0 };
        let zoom_in_r = Rect::new((px + pw - btn_sz).round(), ctrl_y, btn_sz, btn_sz);
        let zoom_out_r = Rect::new((zoom_in_r.x - btn_sz - 6.0).round(), ctrl_y, btn_sz, btn_sz);
        let seg1_w = 56.0;
        let seg2_w = 44.0;
        let win_track_w = seg1_w + seg2_w + 8.0;
        let win_track_r = Rect::new(
            (zoom_out_r.x - win_track_w - 8.0).round(),
            ctrl_y,
            win_track_w,
            26.0,
        );
        let reset_w = 64.0;
        let reset_r = Rect::new(
            (win_track_r.x - reset_w - 6.0).round(),
            ctrl_y,
            reset_w,
            26.0,
        );

        let title_w = if narrow {
            pw
        } else {
            let right_edge = if self.history_zoom_range.is_some() {
                reset_r.x
            } else {
                win_track_r.x
            };
            (right_edge - px - 12.0).max(120.0)
        };
        self.painter.draw_text(
            "系统历史趋势 · 30 天热力图与跨运行追踪",
            Rect::new(px, y0, title_w, 24.0),
            FontStyle::Brand,
            TextAlign::Left,
            &t.text_1,
        );
        self.painter.draw_text(
            "支持滚轮缩放时间窗口、查看 30×24 小时负载分布及长期追踪进程指标",
            Rect::new(px, y0 + 26.0, title_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );

        if self.history_zoom_range.is_some() {
            self.draw_outline_btn(reset_r, "回到最新", true, false, UiAction::ResetHistoryZoom);
        }

        self.draw_segmented_two(
            win_track_r,
            seg1_w,
            "24 小时",
            "7 天",
            !self.history_window_7d,
            self.history_seg_x,
            UiAction::SetHistoryWindow7d(false),
            UiAction::SetHistoryWindow7d(true),
        );

        for (r, glyph, action) in [
            (zoom_out_r, UiGlyph::ZoomOut, UiAction::ZoomHistoryOut),
            (zoom_in_r, UiGlyph::ZoomIn, UiAction::ZoomHistoryIn),
        ] {
            let hov = !overlay_open && r.contains(self.hover_pos.0, self.hover_pos.1);
            widgets::draw_card_frame(
                &self.painter,
                r,
                6.0,
                if hov { t.hover } else { t.panel },
                t.border,
            );
            let ir = Rect::new(r.x + 6.0, r.y + 6.0, 14.0, 14.0);
            self.painter.draw_ui_glyph(glyph, ir, t.text_2);
            self.hit_regions.push(HitRegion { rect: r, action });
        }

        // Refresh history series cache
        let now = now_unix_secs();
        let window_secs = if self.history_window_7d {
            SEVEN_DAYS_SECS
        } else {
            ONE_DAY_SECS
        };
        let (range_start, range_end) = self
            .history_zoom_range
            .unwrap_or_else(|| (now.saturating_sub(window_secs), now));

        let key = (
            self.history_points.len(),
            range_end / 60,
            self.history_window_7d,
            self.history_metric,
            self.history_zoom_range,
        );
        let history_changed = self.history_cache_key != Some(key);
        if history_changed {
            self.history_start = self
                .history_points
                .partition_point(|p| p.timestamp_secs < range_start);
            self.history_end = self
                .history_points
                .partition_point(|p| p.timestamp_secs <= range_end)
                .max(self.history_start);
            let points = &self.history_points[self.history_start..self.history_end];
            self.history_summary = summarize_history(&points.iter().collect::<Vec<_>>());
            self.history_cpu.clear();
            self.history_x.clear();
            self.history_display_range = Some((range_start, range_end));
            for point in points {
                self.history_x.push(history_fraction(
                    point.timestamp_secs,
                    (range_start, range_end),
                ));
                let val = match self.history_metric {
                    HistoryMetric::Cpu => point.cpu_percent,
                    HistoryMetric::Memory => point.memory_percent,
                    HistoryMetric::Disk => point.disk_kbps as f32 / 1024.0,
                    HistoryMetric::Network => point.net_kbps as f32 / 1024.0,
                };
                self.history_cpu.push(val);
            }
            self.history_max = match self.history_metric {
                HistoryMetric::Cpu | HistoryMetric::Memory => 100.0,
                HistoryMetric::Disk | HistoryMetric::Network => {
                    (self.history_cpu.iter().copied().fold(0.0_f32, f32::max) * 1.15).max(2.0)
                }
            };
            self.history_revision = self.history_revision.wrapping_add(1);
            self.history_cache_key = Some(key);
        }

        // 2. Card 1: Trend Chart
        let chart_y = y0 + header_h + 12.0;
        let chart_r = Rect::new(px, chart_y, pw, chart_card_h);
        widgets::draw_card_frame(&self.painter, chart_r, 10.0, t.panel, t.border);

        let cur_span = range_end.saturating_sub(range_start).max(1) as f32;
        let zoom_mult = (window_secs as f32 / cur_span).max(1.0);
        let win_label = if self.history_window_7d {
            "7天"
        } else {
            "24小时"
        };
        let metric_label = match self.history_metric {
            HistoryMetric::Cpu => "CPU 综合负载",
            HistoryMetric::Memory => "物理内存使用",
            HistoryMetric::Disk => "磁盘吞吐",
            HistoryMetric::Network => "网络吞吐",
        };
        let mut tbuf = std::mem::take(&mut self.label_buf);
        let chart_title = format_text(
            &mut tbuf,
            format_args!(
                "过去{win_label} {metric_label}走势（支持滚轮缩放 · {:.1}x）",
                Fixed::new(zoom_mult)
            ),
        );
        self.painter.draw_text(
            chart_title,
            Rect::new(
                chart_r.x + 14.0,
                chart_r.y + 12.0,
                (chart_r.w - 290.0).max(120.0),
                18.0,
            ),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_2,
        );

        // Compute avg / peak
        let (mut max_v, mut sum_v) = (0.0_f32, 0.0_f64);
        for &v in &self.history_cpu {
            max_v = max_v.max(v);
            sum_v += v as f64;
        }
        let avg_v = if self.history_cpu.is_empty() {
            0.0
        } else {
            (sum_v / self.history_cpu.len() as f64) as f32
        };
        let is_pct = matches!(
            self.history_metric,
            HistoryMetric::Cpu | HistoryMetric::Memory
        );
        let stat_right = if is_pct {
            format_text(
                &mut tbuf,
                format_args!(
                    "均值 {:.1}%  ·  峰值 {:.1}%",
                    Fixed::new(avg_v),
                    Fixed::new(max_v)
                ),
            )
        } else {
            format_text(
                &mut tbuf,
                format_args!(
                    "均值 {:.2} MB/s  ·  峰值 {:.2} MB/s",
                    Fixed::new(avg_v),
                    Fixed::new(max_v)
                ),
            )
        };
        self.painter.draw_text(
            stat_right,
            Rect::new(chart_r.x + chart_r.w - 220.0, chart_r.y + 12.0, 206.0, 18.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            &t.text_1,
        );
        self.label_buf = tbuf;

        // Compact metric switcher pills (subtle, inside top-right of chart header if wide enough)
        let m_w = 34.0;
        let m_track_w = m_w * 4.0 + 12.0;
        let m_track_r = Rect::new(
            (chart_r.x + chart_r.w - 220.0 - m_track_w - 8.0).max(chart_r.x + 14.0),
            chart_r.y + 10.0,
            m_track_w,
            22.0,
        );
        let metric_seg_items = [
            widgets::SegmentItem {
                label: "CPU",
                active: self.history_metric == HistoryMetric::Cpu,
                width: Some(m_w),
            },
            widgets::SegmentItem {
                label: "内存",
                active: self.history_metric == HistoryMetric::Memory,
                width: Some(m_w),
            },
            widgets::SegmentItem {
                label: "磁盘",
                active: self.history_metric == HistoryMetric::Disk,
                width: Some(m_w),
            },
            widgets::SegmentItem {
                label: "网络",
                active: self.history_metric == HistoryMetric::Network,
                width: Some(m_w),
            },
        ];
        widgets::draw_segmented_control(
            &self.painter,
            &t,
            self.hover_pos,
            !overlay_open,
            &mut self.hit_regions,
            m_track_r,
            &metric_seg_items,
            widgets::SegmentStyle::Bordered,
            FontStyle::Small,
            &mut |i| {
                UiAction::SetHistoryMetric(match i {
                    0 => HistoryMetric::Cpu,
                    1 => HistoryMetric::Memory,
                    2 => HistoryMetric::Disk,
                    _ => HistoryMetric::Network,
                })
            },
        );

        let plot_r = Rect::new(
            chart_r.x + 14.0,
            chart_r.y + 38.0,
            (chart_r.w - 28.0).max(40.0),
            (chart_r.h - 50.0).max(20.0),
        );
        self.history_plot = plot_r;
        self.history_hover_idx = None;
        let pts_len = self.history_end.saturating_sub(self.history_start);
        if pts_len == 0 {
            self.painter.draw_text(
                if self.history_zoom_range.is_some() {
                    "当前缩放时段内暂无记录，可滚轮缩小或点击缩小按钮"
                } else {
                    "每分钟自动记录一次资源使用情况"
                },
                plot_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
        } else {
            let mkind = match self.history_metric {
                HistoryMetric::Cpu => MetricKind::Cpu,
                HistoryMetric::Memory => MetricKind::Memory,
                HistoryMetric::Disk => MetricKind::Disk,
                HistoryMetric::Network => MetricKind::Network,
            };
            let stroke_col = t.metric_color(mkind);
            let mut area_fill = stroke_col;
            area_fill.a = if t.mode == ThemeMode::Dark {
                0.16
            } else {
                0.12
            };
            self.painter.draw_area_chart_x(
                1,
                self.history_revision,
                plot_r,
                (&self.history_cpu, &self.history_x),
                self.history_max,
                ChartColors {
                    stroke: stroke_col,
                    fill: area_fill,
                    grid: t.border,
                },
            );
            self.hit_regions.push(HitRegion {
                rect: plot_r,
                action: UiAction::TogglePinHistoryPoint,
            });
            let hover_idx = if !overlay_open
                && viewport.contains(self.hover_pos.0, self.hover_pos.1)
                && plot_r.contains(self.hover_pos.0, self.hover_pos.1)
            {
                self.history_index_at(self.hover_pos.0)
            } else {
                None
            };
            self.history_hover_idx = hover_idx;
            if let Some(active_idx) = hover_idx.or(self.history_pinned_idx.filter(|&i| i < pts_len))
                && pts_len >= 2
            {
                let cx = plot_r.x + self.history_x[active_idx] * plot_r.w;
                self.painter.draw_line(
                    cx,
                    plot_r.y,
                    cx,
                    plot_r.y + plot_r.h,
                    1.0,
                    &t.border_strong,
                );
                let pad_y = 10.0;
                let usable_h = (plot_r.h - pad_y * 2.0).max(1.0);
                let val_y = plot_r.y + plot_r.h
                    - pad_y
                    - (self.history_cpu[active_idx] / self.history_max).clamp(0.0, 1.0) * usable_h;
                self.painter.fill_circle(cx, val_y, 4.0, &t.panel);
                self.painter.stroke_circle(cx, val_y, 4.0, 1.5, &stroke_col);
            }
        }

        // 3. Card 2: 30天 × 24小时系统负载热力图 (30 cols × 12 rows, 2h/cell, monochrome scale)
        let heatmap_y = chart_r.y + chart_r.h + 14.0;
        let heatmap_r = Rect::new(px, heatmap_y, pw, heatmap_card_h);
        widgets::draw_card_frame(&self.painter, heatmap_r, 10.0, t.panel, t.border);

        let offset = local_utc_offset_secs(now);
        let hm_key = (self.history_points.len(), now / 60, offset);
        if self.heatmap_cache_key != Some(hm_key) {
            self.heatmap_data = build_30d_heatmap(&self.history_points, now, local_utc_offset_secs);
            self.heatmap_anomalies = detect_anomalies(&self.history_points);
            self.heatmap_cache_key = Some(hm_key);
        }

        self.painter.draw_text(
            "30 天 × 24 小时系统负载热力图",
            Rect::new(heatmap_r.x + 14.0, heatmap_r.y + 12.0, 240.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );

        let grid_x = heatmap_r.x + 14.0;
        let grid_y = heatmap_r.y + 38.0;
        let grid_w = (heatmap_r.w - 28.0).max(120.0);
        let grid_h = 136.0;
        let cols = HEATMAP_DAYS; // 30
        let rows = 12usize; // 2h per row
        let cell_gap = 3.0;
        let cell_w = ((grid_w - cell_gap * (cols as f32 - 1.0)) / cols as f32).max(2.0);
        let cell_h = ((grid_h - cell_gap * (rows as f32 - 1.0)) / rows as f32).max(4.0);

        let mut hovered_block: Option<(u64, f32, f32, u32)> = None;
        for day in 0..cols {
            for row in 0..rows {
                let h0 = row * 2;
                let h1 = h0 + 1;
                let idx0 = day * HOURS_PER_DAY + h0;
                let idx1 = day * HOURS_PER_DAY + h1;
                let c0 = self.heatmap_data.cells.get(idx0);
                let c1 = self.heatmap_data.cells.get(idx1);
                let s0 = c0.map_or(0, |c| c.sample_count);
                let s1 = c1.map_or(0, |c| c.sample_count);
                let total_samples = s0 + s1;
                let avg_cpu = if total_samples > 0 {
                    let sum = c0.map_or(0.0, |c| c.avg_cpu * s0 as f32)
                        + c1.map_or(0.0, |c| c.avg_cpu * s1 as f32);
                    sum / total_samples as f32
                } else {
                    0.0
                };
                let peak_cpu = c0
                    .map_or(0.0_f32, |c| c.peak_cpu)
                    .max(c1.map_or(0.0_f32, |c| c.peak_cpu));
                let start_secs = c0.map_or(0, |c| c.bucket_start_secs);
                let end_secs = c1.map_or(start_secs + 7200, |c| c.bucket_end_secs);

                let cx = grid_x + day as f32 * (cell_w + cell_gap);
                let cy = grid_y + row as f32 * (cell_h + cell_gap);
                let cr = Rect::new(cx, cy, cell_w, cell_h);

                let col = if total_samples == 0 {
                    if t.mode == ThemeMode::Dark {
                        D2D1_COLOR_F {
                            r: 0.14,
                            g: 0.15,
                            b: 0.17,
                            a: 1.0,
                        }
                    } else {
                        D2D1_COLOR_F {
                            r: 0.93,
                            g: 0.94,
                            b: 0.95,
                            a: 1.0,
                        }
                    }
                } else {
                    let level = (avg_cpu / 100.0).clamp(0.0, 1.0);
                    if t.mode == ThemeMode::Dark {
                        let v = 0.24 + level * 0.62;
                        D2D1_COLOR_F {
                            r: v,
                            g: v,
                            b: v + 0.02,
                            a: 1.0,
                        }
                    } else {
                        let v = 0.86 - level * 0.68;
                        D2D1_COLOR_F {
                            r: v,
                            g: v,
                            b: v + 0.015,
                            a: 1.0,
                        }
                    }
                };
                self.painter.fill_rounded_rect(cr, 2.5, &col);
                if !overlay_open && cr.contains(self.hover_pos.0, self.hover_pos.1) {
                    self.painter
                        .stroke_rounded_rect(cr, 2.5, 1.0, &t.border_strong);
                    hovered_block = Some((start_secs, avg_cpu, peak_cpu, total_samples));
                }
                if total_samples > 0 {
                    self.hit_regions.push(HitRegion {
                        rect: cr,
                        action: UiAction::JumpToHistoryRange(start_secs, end_secs),
                    });
                }
            }
        }

        let mut hbuf = std::mem::take(&mut self.label_buf);
        let right_hint = if let Some((ts, avg, peak, cnt)) = hovered_block {
            let tstr = format_unix_local_into(&mut self.fmt_buf, ts);
            if cnt == 0 {
                format_text(&mut hbuf, format_args!("{tstr} · 无采样记录"))
            } else {
                format_text(
                    &mut hbuf,
                    format_args!(
                        "{tstr} · 均值 {:.1}% · 峰值 {:.1}% ({cnt} 样本)",
                        Fixed::new(avg),
                        Fixed::new(peak)
                    ),
                )
            }
        } else {
            format_text(&mut hbuf, format_args!("悬停任意色块查看小时均值"))
        };
        self.painter.draw_text(
            right_hint,
            Rect::new(
                heatmap_r.x + 250.0,
                heatmap_r.y + 12.0,
                (heatmap_r.w - 264.0).max(80.0),
                18.0,
            ),
            FontStyle::Small,
            TextAlign::Right,
            &t.text_3,
        );
        self.label_buf = hbuf;

        let foot_y = grid_y + grid_h + 10.0;
        self.painter.draw_text(
            "30 天前",
            Rect::new(grid_x, foot_y, 70.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        self.painter.draw_text(
            "15 天前",
            Rect::new(grid_x + grid_w * 0.5 - 35.0, foot_y, 70.0, 16.0),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );
        self.painter.draw_text(
            "今天 · 00:00-22:00 (2h/格)",
            Rect::new(grid_x + grid_w - 190.0, foot_y, 190.0, 16.0),
            FontStyle::Small,
            TextAlign::Right,
            &t.text_3,
        );

        // 4. Card 3: 跨运行进程追踪 (Process Watch)
        let watch_y = heatmap_r.y + heatmap_r.h + 14.0;
        let watch_r = Rect::new(px, watch_y, pw, watch_card_h);
        widgets::draw_card_frame(&self.painter, watch_r, 10.0, t.panel, t.border);

        #[cfg(test)]
        {
            self.history_chart_bottom_y = chart_r.y + chart_r.h;
            self.history_stats_top_y = heatmap_r.y;
            self.history_stats_bottom_y = heatmap_r.y + heatmap_r.h;
            self.history_top_row_y = watch_r.y;
            let cols = ((pw + 8.0) / 98.0).floor().clamp(1.0, 5.0) as usize;
            let card_w = (pw - (cols - 1) as f32 * 8.0) / cols as f32;
            for i in 0..5 {
                self.history_top_rects[i] = Rect::new(
                    px + (i % cols) as f32 * (card_w + 8.0),
                    watch_r.y + 42.0 + (i / cols) as f32 * 20.0,
                    card_w,
                    18.0,
                );
            }
        }

        self.painter.draw_text(
            "跨运行进程追踪 (Process Watch)",
            Rect::new(watch_r.x + 14.0, watch_r.y + 11.0, 260.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        let mut wbuf = std::mem::take(&mut self.label_buf);
        let watch_sub = format_text(
            &mut wbuf,
            format_args!("保留 7 天 · {} 个已关注程序", watch_programs.len()),
        );
        self.painter.draw_text(
            watch_sub,
            Rect::new(watch_r.x + watch_r.w - 200.0, watch_r.y + 11.0, 186.0, 18.0),
            FontStyle::Small,
            TextAlign::Right,
            &t.text_3,
        );
        self.painter.draw_line(
            watch_r.x + 1.0,
            watch_r.y + 39.0,
            watch_r.x + watch_r.w - 1.0,
            watch_r.y + 39.0,
            1.0,
            &t.border,
        );

        if watch_programs.is_empty() {
            self.painter.draw_text(
                "尚未观察任何进程 · 在进程列表右键或详情页点击「追踪」即可开始记录",
                Rect::new(watch_r.x + 14.0, watch_r.y + 44.0, watch_r.w - 28.0, 36.0),
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
        } else {
            let mut row_y = watch_r.y + 40.0;
            for (i, prog) in watch_programs.iter().enumerate() {
                let rr = Rect::new(watch_r.x + 1.0, row_y, watch_r.w - 2.0, 40.0);
                let hov = !overlay_open && rr.contains(self.hover_pos.0, self.hover_pos.1);
                if hov {
                    self.painter.fill_rect(rr, &t.hover);
                }
                if i > 0 {
                    self.painter.draw_line(
                        watch_r.x + 14.0,
                        row_y,
                        watch_r.x + watch_r.w - 14.0,
                        row_y,
                        1.0,
                        &t.border,
                    );
                }

                // Name + runs/duration
                let name_w = (prog.name.len() as f32 * 7.8 + 12.0).clamp(72.0, 190.0);
                self.painter.draw_text(
                    &prog.name,
                    Rect::new(watch_r.x + 14.0, row_y, name_w, 40.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    &t.text_1,
                );
                let latest = prog.runs.back();
                let dur_secs = latest.map_or(0, |r| {
                    let end = if r.ended {
                        r.samples
                            .back()
                            .map_or(r.started_at_secs, |s| s.timestamp_secs)
                    } else {
                        now
                    };
                    end.saturating_sub(r.started_at_secs)
                });
                let hrs = dur_secs / 3600;
                let mins = (dur_secs % 3600) / 60;
                let secs = dur_secs % 60;
                let meta = if hrs > 0 {
                    format_text(
                        &mut wbuf,
                        format_args!("{} 次运行 · 最近 {}h {:02}m", prog.runs.len(), hrs, mins),
                    )
                } else {
                    format_text(
                        &mut wbuf,
                        format_args!(
                            "{} 次运行 · 最近 {:02}m {:02}s",
                            prog.runs.len(),
                            mins,
                            secs
                        ),
                    )
                };
                self.painter.draw_text(
                    meta,
                    Rect::new(
                        watch_r.x + 14.0 + name_w + 4.0,
                        row_y,
                        (watch_r.w - name_w - 370.0).max(80.0),
                        40.0,
                    ),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );

                // Aggregate stats across latest run (or all runs)
                let (avg_cpu, peak_cpu, peak_mem, running) = if let Some(r) = latest {
                    let st = r.stats();
                    (st.avg_cpu, st.peak_cpu, st.peak_memory_bytes, !r.ended)
                } else {
                    (0.0, 0.0, 0, false)
                };
                let status_w = 54.0;
                let mem_w = 112.0;
                let cpu_w = 164.0;
                let status_x = watch_r.x + watch_r.w - 14.0 - status_w;
                let mem_x = status_x - mem_w - 8.0;
                let cpu_x = mem_x - cpu_w - 8.0;

                let cpu_txt = format_text(
                    &mut wbuf,
                    format_args!(
                        "CPU 均 {:.1}% / 峰 {:.1}%",
                        Fixed::new(avg_cpu),
                        Fixed::new(peak_cpu)
                    ),
                );
                self.painter.draw_text(
                    cpu_txt,
                    Rect::new(cpu_x, row_y, cpu_w, 40.0),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    &t.text_2,
                );

                self.fmt_buf.clear();
                write_mem_unit(&mut self.fmt_buf, peak_mem, self.byte_unit);
                let mem_txt = format_text(&mut wbuf, format_args!("内存 峰 {}", self.fmt_buf));
                self.painter.draw_text(
                    mem_txt,
                    Rect::new(mem_x, row_y, mem_w, 40.0),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    &t.text_1,
                );

                self.painter.draw_text(
                    if running { "运行中" } else { "已结束" },
                    Rect::new(status_x, row_y, status_w, 40.0),
                    FontStyle::Small,
                    TextAlign::Right,
                    &if running { t.success } else { t.text_3 },
                );

                self.hit_regions.push(HitRegion {
                    rect: rr,
                    action: UiAction::SelectWatchProgram(i),
                });
                row_y += 40.0;
            }
        }
        self.label_buf = wbuf;
    }

    #[allow(dead_code)]
    #[inline(never)]
    fn draw_history_system(&mut self, right_r: Rect, px: f32, pw: f32, overlay_open: bool) {
        let t = self.theme;
        let seg1_w = 64.0;
        let seg2_w = 56.0;
        let track_w = seg1_w + seg2_w + 8.0;
        let narrow = pw < 570.0;
        let controls_h = if pw < 354.0 {
            112.0
        } else if narrow {
            80.0
        } else {
            48.0
        };
        let top_cols = ((pw + 8.0) / 98.0).floor().clamp(1.0, 5.0) as usize;
        let top_rows = 5usize.div_ceil(top_cols);
        let required_h =
            52.0 + controls_h + 120.0 + 14.0 + 58.0 + 14.0 + 20.0 + top_rows as f32 * 50.0 + 12.0;
        let viewport = Rect::new(
            right_r.x,
            right_r.y + 50.0,
            right_r.w,
            (right_r.h - 50.0).max(1.0),
        );
        self.list_scroll.viewport = viewport;
        self.list_scroll.content_h = (required_h - 50.0).max(viewport.h);
        self.clamp_list_scroll(viewport.h, self.list_scroll.content_h);
        let right_r = Rect::new(
            right_r.x,
            right_r.y - self.list_scroll.offset,
            right_r.w,
            right_r.h.max(required_h),
        );
        let seg_y = (right_r.y + 52.0 + if narrow { 32.0 } else { 0.0 }).round();
        let track_r = Rect::new(
            if pw < 354.0 {
                px
            } else {
                (px + pw - track_w).round()
            },
            seg_y + if pw < 354.0 { 34.0 } else { 0.0 },
            track_w,
            28.0,
        );

        let seg_pad = 3.0;
        let seg_gap = 2.0;
        let m_seg_w = 48.0;
        let metric_track_w = m_seg_w * 4.0 + seg_gap * 3.0 + seg_pad * 2.0;
        let metric_track_r = Rect::new(
            if narrow {
                px
            } else {
                (track_r.x - metric_track_w - 10.0).round()
            },
            seg_y,
            metric_track_w,
            28.0,
        );

        let reset_w = 72.0;
        if self.history_zoom_range.is_some() {
            let reset_r = Rect::new(
                if pw < 354.0 {
                    px + track_w + 10.0
                } else if narrow {
                    px + pw - reset_w
                } else {
                    (metric_track_r.x - reset_w - 10.0).round()
                },
                if pw < 354.0 {
                    track_r.y
                } else if narrow {
                    right_r.y + 52.0
                } else {
                    seg_y
                },
                reset_w,
                28.0,
            );
            self.draw_outline_btn(reset_r, "回到最新", true, false, UiAction::ResetHistoryZoom);
        }

        let now = now_unix_secs();
        let window_secs = if self.history_window_7d {
            SEVEN_DAYS_SECS
        } else {
            ONE_DAY_SECS
        };
        let (range_start, range_end) = self
            .history_zoom_range
            .unwrap_or_else(|| (now.saturating_sub(window_secs), now));

        let key = (
            self.history_points.len(),
            range_end / 60,
            self.history_window_7d,
            self.history_metric,
            self.history_zoom_range,
        );
        let history_changed = self.history_cache_key != Some(key);
        if history_changed {
            self.history_start = self
                .history_points
                .partition_point(|p| p.timestamp_secs < range_start);
            self.history_end = self
                .history_points
                .partition_point(|p| p.timestamp_secs <= range_end)
                .max(self.history_start);
            let points = &self.history_points[self.history_start..self.history_end];
            self.history_summary = summarize_history(&points.iter().collect::<Vec<_>>());
            self.history_cpu.clear();
            self.history_x.clear();
            self.history_display_range = Some((range_start, range_end));
            for point in points {
                self.history_x.push(history_fraction(
                    point.timestamp_secs,
                    (range_start, range_end),
                ));
                let val = match self.history_metric {
                    HistoryMetric::Cpu => point.cpu_percent,
                    HistoryMetric::Memory => point.memory_percent,
                    HistoryMetric::Disk => point.disk_kbps as f32 / 1024.0,
                    HistoryMetric::Network => point.net_kbps as f32 / 1024.0,
                };
                self.history_cpu.push(val);
            }
            self.history_max = match self.history_metric {
                HistoryMetric::Cpu | HistoryMetric::Memory => 100.0,
                HistoryMetric::Disk | HistoryMetric::Network => {
                    (self.history_cpu.iter().copied().fold(0.0_f32, f32::max) * 1.15).max(2.0)
                }
            };
            self.history_revision = self.history_revision.wrapping_add(1);
            self.history_cache_key = Some(key);
        }

        let pts_len = self.history_end.saturating_sub(self.history_start);
        let sub_w = if narrow {
            (pw - if self.history_zoom_range.is_some() && pw >= 354.0 {
                82.0
            } else {
                0.0
            })
            .max(1.0)
        } else {
            (metric_track_r.x
                - px
                - if self.history_zoom_range.is_some() {
                    reset_w + 22.0
                } else {
                    12.0
                })
            .max(80.0)
        };
        if history_changed {
            if let Some((zs, ze)) = self.history_zoom_range {
                let s_str = format_unix_local(zs);
                let e_str = format_unix_local(ze);
                format_text(
                    &mut self.history_range_text,
                    format_args!("缩放区间 {s_str} ~ {e_str} · {pts_len} 条记录（滚轮缩放）"),
                );
            } else {
                let win_label = if self.history_window_7d {
                    "7 天"
                } else {
                    "24 小时"
                };
                format_text(
                    &mut self.history_range_text,
                    format_args!("最近 {win_label} · {pts_len} 条记录（图表区滚轮可缩放）"),
                );
            }
        }
        self.painter.draw_text(
            &self.history_range_text,
            Rect::new(
                px,
                if narrow {
                    right_r.y + 54.0
                } else {
                    seg_y + 6.0
                },
                sub_w,
                16.0,
            ),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );

        let metric_seg_items = [
            widgets::SegmentItem {
                label: "CPU",
                active: self.history_metric == HistoryMetric::Cpu,
                width: Some(m_seg_w),
            },
            widgets::SegmentItem {
                label: "内存",
                active: self.history_metric == HistoryMetric::Memory,
                width: Some(m_seg_w),
            },
            widgets::SegmentItem {
                label: "磁盘",
                active: self.history_metric == HistoryMetric::Disk,
                width: Some(m_seg_w),
            },
            widgets::SegmentItem {
                label: "网络",
                active: self.history_metric == HistoryMetric::Network,
                width: Some(m_seg_w),
            },
        ];
        widgets::draw_segmented_control(
            &self.painter,
            &t,
            self.hover_pos,
            !overlay_open,
            &mut self.hit_regions,
            metric_track_r,
            &metric_seg_items,
            widgets::SegmentStyle::Bordered,
            FontStyle::Small,
            &mut |i| {
                UiAction::SetHistoryMetric(match i {
                    0 => HistoryMetric::Cpu,
                    1 => HistoryMetric::Memory,
                    2 => HistoryMetric::Disk,
                    _ => HistoryMetric::Network,
                })
            },
        );

        self.draw_segmented_two(
            track_r,
            seg1_w,
            "24 小时",
            "7 天",
            !self.history_window_7d,
            self.history_seg_x,
            UiAction::SetHistoryWindow7d(false),
            UiAction::SetHistoryWindow7d(true),
        );

        let chart_y = right_r.y + 52.0 + controls_h;
        let chart_h = (right_r.h - (chart_y - right_r.y) - 130.0 - top_rows as f32 * 50.0)
            .clamp(120.0, 310.0);
        let chart_r = Rect::new(px, chart_y, pw, chart_h);
        widgets::draw_card_frame(&self.painter, chart_r, 12.0, t.panel, t.border);

        let axis_w = 48.0;
        let plot_r = Rect::new(
            chart_r.x + 12.0 + axis_w,
            chart_r.y + 12.0,
            (chart_r.w - 24.0 - axis_w).max(40.0),
            (chart_r.h - 24.0).max(20.0),
        );
        self.history_plot = plot_r;
        self.history_hover_idx = None;
        if pts_len == 0 {
            self.painter.draw_text(
                if self.history_zoom_range.is_some() {
                    "当前缩放时段内暂无记录，可滚轮缩小或点击「回到最新」"
                } else {
                    "每分钟自动记录一次资源使用情况"
                },
                chart_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
            return;
        }

        let chart_max = self.history_max;
        let mkind = match self.history_metric {
            HistoryMetric::Cpu => MetricKind::Cpu,
            HistoryMetric::Memory => MetricKind::Memory,
            HistoryMetric::Disk => MetricKind::Disk,
            HistoryMetric::Network => MetricKind::Network,
        };
        let stroke_col = t.metric_color(mkind);
        let mut area_fill = stroke_col;
        area_fill.a = if t.mode == ThemeMode::Dark {
            0.16
        } else {
            0.10
        };
        self.painter.draw_area_chart_x(
            1,
            self.history_revision,
            plot_r,
            (&self.history_cpu, &self.history_x),
            chart_max,
            ChartColors {
                stroke: stroke_col,
                fill: area_fill,
                grid: t.border,
            },
        );

        let is_pct = matches!(
            self.history_metric,
            HistoryMetric::Cpu | HistoryMetric::Memory
        );
        let mut axis_buf = std::mem::take(&mut self.label_buf);
        for (frac, y_off) in [
            (1.0_f32, plot_r.y - 2.0),
            (0.5, plot_r.y + plot_r.h * 0.5 - 7.0),
            (0.0, plot_r.y + plot_r.h - 12.0),
        ] {
            let v = chart_max * frac;
            let lbl = if is_pct {
                format_text(&mut axis_buf, format_args!("{v:.0}%", v = Fixed::new(v)))
            } else {
                format_text(&mut axis_buf, format_args!("{v:.1}M", v = Fixed::new(v)))
            };
            self.painter.draw_text(
                lbl,
                Rect::new(chart_r.x + 8.0, y_off, axis_w - 4.0, 14.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                &t.text_3,
            );
        }
        self.label_buf = axis_buf;

        self.hit_regions.push(HitRegion {
            rect: chart_r,
            action: UiAction::TogglePinHistoryPoint,
        });

        let hover_idx = if !overlay_open
            && viewport.contains(self.hover_pos.0, self.hover_pos.1)
            && plot_r.contains(self.hover_pos.0, self.hover_pos.1)
        {
            self.history_index_at(self.hover_pos.0)
        } else {
            None
        };
        self.history_hover_idx = hover_idx;
        let active_idx = hover_idx
            .or(self.history_pinned_idx.filter(|&i| i < pts_len))
            .unwrap_or(pts_len - 1);

        if pts_len >= 2 {
            let cx = plot_r.x + self.history_x[active_idx] * plot_r.w;
            self.painter
                .draw_line(cx, plot_r.y, cx, plot_r.y + plot_r.h, 1.0, &t.border_strong);
            let pad_y = 10.0;
            let usable_h = (plot_r.h - pad_y * 2.0).max(1.0);
            let val_y = plot_r.y + plot_r.h
                - pad_y
                - (self.history_cpu[active_idx] / chart_max).clamp(0.0, 1.0) * usable_h;
            self.painter.fill_circle(cx, val_y, 4.0, &stroke_col);
        }

        let stats_y = chart_r.y + chart_r.h + 14.0;
        let stat_h = 58.0;
        let (mut min_v, mut max_v, mut sum_v) = (f32::MAX, 0.0_f32, 0.0_f64);
        for &v in &self.history_cpu {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
            sum_v += v as f64;
        }
        if self.history_cpu.is_empty() {
            min_v = 0.0;
        }
        let avg_v = if self.history_cpu.is_empty() {
            0.0
        } else {
            (sum_v / self.history_cpu.len() as f64) as f32
        };
        let cur_v = self.history_cpu.get(active_idx).copied().unwrap_or(0.0);

        if self.history_point_key != Some((self.history_revision, active_idx)) {
            let fmt_val = |v: f32| {
                if is_pct {
                    format!("{v:.1}%", v = Fixed::new(v))
                } else {
                    format!("{v:.2} MB/s", v = Fixed::new(v))
                }
            };
            self.history_summary_text[0] = fmt_val(cur_v);
            self.history_summary_text[1] = fmt_val(avg_v);
            self.history_summary_text[2] = fmt_val(max_v);
            self.history_summary_text[3] = fmt_val(min_v);

            let active_pt = &self.history_points[self.history_start + active_idx];
            let ts_str = format_unix_local(active_pt.timestamp_secs);
            format_text(
                &mut self.history_top_header,
                format_args!("当时 Top 5 繁忙进程 · {ts_str}"),
            );
            for (i, (out, tp)) in self
                .history_top_text
                .iter_mut()
                .zip(&active_pt.top_processes)
                .enumerate()
            {
                format_text(
                    &mut out.0,
                    format_args!(
                        "{}. {}",
                        i + 1,
                        if tp.name.is_empty() { "—" } else { &tp.name }
                    ),
                );
                if tp.name.is_empty() {
                    out.1.clear();
                    out.1.push_str("无记录");
                } else {
                    format_text(
                        &mut out.1,
                        format_args!("{:.1}% · {}M", Fixed::new(tp.cpu_percent), tp.memory_mb),
                    );
                }
            }
            self.history_point_key = Some((self.history_revision, active_idx));
        }

        let cur_label = if hover_idx.is_some() || self.history_pinned_idx.is_some() {
            "选中时刻"
        } else {
            "当前值"
        };
        let stat_items = [
            (cur_label, self.history_summary_text[0].as_str()),
            ("平均值", self.history_summary_text[1].as_str()),
            ("峰值", self.history_summary_text[2].as_str()),
            ("最低值", self.history_summary_text[3].as_str()),
        ];
        widgets::draw_stat_tiles(&self.painter, &t, px, stats_y, pw, stat_h, &stat_items);

        let top_y = stats_y + stat_h + 14.0;
        #[cfg(test)]
        {
            self.history_chart_bottom_y = chart_r.y + chart_r.h;
            self.history_stats_top_y = stats_y;
            self.history_stats_bottom_y = stats_y + stat_h;
            self.history_top_row_y = top_y;
        }
        self.painter.draw_text(
            &self.history_top_header,
            Rect::new(px, top_y, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );

        let pill_y = top_y + 20.0;
        let card_w = (pw - (top_cols - 1) as f32 * 8.0) / top_cols as f32;
        for (i, (title, sub)) in self.history_top_text.iter().enumerate() {
            let tr = Rect::new(
                px + (i % top_cols) as f32 * (card_w + 8.0),
                pill_y + (i / top_cols) as f32 * 50.0,
                card_w,
                42.0,
            );
            #[cfg(test)]
            {
                self.history_top_rects[i] = tr;
            }
            widgets::draw_card_frame(&self.painter, tr, 8.0, t.panel, t.border);
            self.painter.draw_text(
                title,
                Rect::new(tr.x + 8.0, tr.y + 4.0, (tr.w - 16.0).max(16.0), 18.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                sub,
                Rect::new(tr.x + 8.0, tr.y + 22.0, (tr.w - 16.0).max(16.0), 16.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_3,
            );
        }
    }

    #[inline(never)]
    fn draw_history_heatmap(&mut self, right_r: Rect, px: f32, pw: f32, overlay_open: bool) {
        let t = self.theme;
        let now = now_unix_secs();
        let offset = local_utc_offset_secs(now);
        let cache_key = (self.history_points.len(), now / 60, offset);
        if self.heatmap_cache_key != Some(cache_key) {
            self.heatmap_data = build_30d_heatmap(&self.history_points, now, local_utc_offset_secs);
            self.heatmap_anomalies = detect_anomalies(&self.history_points);
            self.heatmap_cache_key = Some(cache_key);
        }

        let mut buf = std::mem::take(&mut self.label_buf);
        let summary_txt = format_text(
            &mut buf,
            format_args!(
                "近 30 天每小时资源使用情况 · 活跃 {} 天 / {} 小时 · {} 条异常事件",
                self.heatmap_data.active_days,
                self.heatmap_data.active_hours,
                self.heatmap_anomalies.len()
            ),
        );
        self.painter.draw_text(
            summary_txt,
            Rect::new(px, right_r.y + 54.0, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        self.label_buf = buf;

        let card_y = right_r.y + 78.0;
        let card_h = 236.0;
        let card_r = Rect::new(px, card_y, pw, card_h);
        widgets::draw_card_frame(&self.painter, card_r, 12.0, t.panel, t.border);

        let grid_x = card_r.x + 36.0;
        let grid_y = card_r.y + 26.0;
        let grid_w = (card_r.w - 50.0).max(120.0);
        let grid_h = 176.0;
        let cell_gap = 2.0;
        let cell_w =
            ((grid_w - cell_gap * (HEATMAP_DAYS as f32 - 1.0)) / HEATMAP_DAYS as f32).max(1.0);
        let cell_h =
            ((grid_h - cell_gap * (HOURS_PER_DAY as f32 - 1.0)) / HOURS_PER_DAY as f32).max(4.0);

        // Hour labels on left
        for h in [0_usize, 6, 12, 18, 23] {
            let hy = grid_y + h as f32 * (cell_h + cell_gap) - 3.0;
            let mut hbuf = std::mem::take(&mut self.label_buf);
            let htxt = format_text(&mut hbuf, format_args!("{h:02}:00"));
            self.painter.draw_text(
                htxt,
                Rect::new(card_r.x + 4.0, hy, 28.0, 12.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                &t.text_3,
            );
            self.label_buf = hbuf;
        }

        self.heatmap_cells.clear();
        let mut hovered_cell = None;
        let base_accent = t.metric_color(MetricKind::Cpu);
        for cell in &self.heatmap_data.cells {
            let cx = grid_x + f32::from(cell.day_offset) * (cell_w + cell_gap);
            let cy = grid_y + f32::from(cell.hour) * (cell_h + cell_gap);
            let cr = Rect::new(cx, cy, cell_w, cell_h);
            self.heatmap_cells.push(cr);
            let col = if cell.sample_count == 0 {
                t.subtle
            } else if cell.peak_cpu >= 85.0 || cell.peak_mem >= 88.0 {
                t.danger
            } else if cell.avg_cpu >= 55.0 {
                t.amber
            } else {
                let alpha = (0.18 + (cell.avg_cpu / 100.0) * 0.72).clamp(0.18, 0.90);
                D2D1_COLOR_F {
                    r: base_accent.r,
                    g: base_accent.g,
                    b: base_accent.b,
                    a: alpha,
                }
            };
            self.painter.fill_rounded_rect(cr, 2.0, &col);
            if !overlay_open && cr.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter
                    .stroke_rounded_rect(cr, 2.0, 1.0, &t.border_strong);
                hovered_cell = Some(*cell);
            }
            if cell.sample_count > 0 {
                self.hit_regions.push(HitRegion {
                    rect: cr,
                    action: UiAction::JumpToHistoryRange(
                        cell.bucket_start_secs,
                        cell.bucket_end_secs,
                    ),
                });
            }
        }

        // Hover info or legend
        let info_y = card_r.y + card_r.h - 24.0;
        if let Some(cell) = hovered_cell {
            let ts = format_unix_local_into(&mut self.fmt_buf, cell.bucket_start_secs);
            let mut ibuf = std::mem::take(&mut self.label_buf);
            let txt = if cell.sample_count == 0 {
                format_text(&mut ibuf, format_args!("{ts} · 无记录"))
            } else {
                format_text(
                    &mut ibuf,
                    format_args!(
                        "{ts} · CPU 均值 {:.1}% / 峰值 {:.1}% · 内存均值 {:.1}% · {} 条样本（点击定位）",
                        Fixed::new(cell.avg_cpu),
                        Fixed::new(cell.peak_cpu),
                        Fixed::new(cell.avg_mem),
                        cell.sample_count
                    ),
                )
            };
            self.painter.draw_text(
                txt,
                Rect::new(grid_x, info_y, grid_w, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_2,
            );
            self.label_buf = ibuf;
        } else {
            self.painter.draw_text(
                "纵轴 00–23 时 · 横轴近 30 天（点击有记录时段可跳转放大查看）",
                Rect::new(grid_x, info_y, grid_w, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
        }

        // Anomaly events section below heatmap
        let ev_hdr_y = card_r.y + card_r.h + 14.0;
        self.painter.draw_text(
            "资源异常事件（CPU ≥ 85% 或内存 ≥ 88%）",
            Rect::new(px, ev_hdr_y, pw, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_2,
        );

        let list_y = ev_hdr_y + 22.0;
        let list_h = (right_r.y + right_r.h - list_y - 12.0).max(60.0);
        let list_r = Rect::new(px, list_y, pw, list_h);
        self.list_scroll.viewport = list_r;

        if self.heatmap_anomalies.is_empty() {
            widgets::draw_card_frame(&self.painter, list_r, 10.0, t.panel, t.border);
            self.painter.draw_text(
                "近期未检测到 CPU ≥ 85% 或内存 ≥ 88% 的持续异常事件",
                list_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
            return;
        }

        let row_h = 44.0;
        let row_gap = 6.0;
        let content_h = self.heatmap_anomalies.len() as f32 * (row_h + row_gap);
        self.list_scroll.content_h = content_h;
        let max_scroll = (content_h - list_r.h).max(0.0);
        self.list_scroll.offset = self.list_scroll.offset.clamp(0.0, max_scroll);

        let _clip = self.painter.push_clip(list_r);
        let hit_start = self.hit_regions.len();
        for (i, ev) in self.heatmap_anomalies.iter().enumerate() {
            let ry = list_r.y + i as f32 * (row_h + row_gap) - self.list_scroll.offset;
            if ry + row_h < list_r.y || ry > list_r.y + list_r.h {
                continue;
            }
            let rr = Rect::new(list_r.x, ry, list_r.w, row_h);
            let hovered = !overlay_open && rr.contains(self.hover_pos.0, self.hover_pos.1);
            widgets::draw_card_frame(
                &self.painter,
                rr,
                8.0,
                if hovered { t.hover } else { t.panel },
                t.border,
            );
            let badge_col = match ev.kind {
                AnomalyKind::CpuHigh => t.danger,
                AnomalyKind::MemoryTight => t.amber,
            };
            self.painter
                .fill_circle(rr.x + 14.0, rr.y + row_h * 0.5, 4.0, &badge_col);

            let mut ebuf = std::mem::take(&mut self.label_buf);
            let s_str = format_unix_local_into(&mut self.fmt_buf, ev.start_secs);
            format_text(&mut ebuf, format_args!("{} · {s_str} ~ ", ev.kind.label()));
            ebuf.push_str(format_unix_local_into(&mut self.fmt_buf, ev.end_secs));
            let title = &ebuf;
            self.painter.draw_text(
                title,
                Rect::new(rr.x + 26.0, rr.y + 6.0, (rr.w - 180.0).max(80.0), 16.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            let sub = format_text(
                &mut ebuf,
                format_args!(
                    "峰值 {:.1}% · 均值 {:.1}% · 持续 {} 次采样",
                    Fixed::new(ev.peak_value),
                    Fixed::new(ev.avg_value),
                    ev.sample_count
                ),
            );
            self.painter.draw_text(
                sub,
                Rect::new(rr.x + 26.0, rr.y + 23.0, (rr.w - 180.0).max(80.0), 15.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_3,
            );
            self.label_buf = ebuf;
            self.painter.draw_text(
                "定位时段 →",
                Rect::new(rr.x + rr.w - 92.0, rr.y, 80.0, row_h),
                FontStyle::Small,
                TextAlign::Right,
                &t.text_2,
            );
            self.hit_regions.push(HitRegion {
                rect: rr,
                action: UiAction::JumpToHistoryRange(
                    ev.start_secs.saturating_sub(1800),
                    ev.end_secs.saturating_add(1800),
                ),
            });
        }
        drop(_clip);
        self.clip_regions_since(
            hit_start,
            self.dbl_regions.len(),
            self.rclick_regions.len(),
            list_r,
        );
    }

    #[inline(never)]
    fn draw_history_watch(
        &mut self,
        right_r: Rect,
        px: f32,
        pw: f32,
        overlay_open: bool,
        state: &AppState,
    ) {
        let t = self.theme;
        let programs = &state.process_watch.programs;
        if programs.is_empty() {
            let empty_r = Rect::new(px, right_r.y + 68.0, pw, (right_r.h - 90.0).max(120.0));
            widgets::draw_empty_state(
                &self.painter,
                &t,
                empty_r,
                "尚未观察任何进程 · 在进程列表右键菜单或详情「概览」中点击「观察进程」即可跨次运行记录指标",
                None,
                Some(12.0),
            );
            return;
        }

        let prog_idx = self.watch_selected_prog.min(programs.len() - 1);
        let prog = &programs[prog_idx];
        let program_changed = self.watch_program_key.as_ref() != prog.key;
        if program_changed {
            self.watch_program_key = Arc::from(prog.key.as_str());
            self.watch_cache_key = None;
        }

        // Program selector strip
        let py = right_r.y + 54.0;
        let strip = Rect::new(px, py, (pw - 90.0).max(40.0), 40.0);
        self.watch_hscroll.viewport = strip;
        self.watch_hscroll.content_w = programs
            .iter()
            .map(|p| (p.name.len() as f32 * 7.5 + 36.0).clamp(88.0, 180.0) + 6.0)
            .sum::<f32>()
            - 6.0;
        if program_changed {
            let selected_x: f32 = programs
                .iter()
                .take(prog_idx)
                .map(|p| (p.name.len() as f32 * 7.5 + 36.0).clamp(88.0, 180.0) + 6.0)
                .sum();
            self.watch_hscroll.offset = selected_x;
        }
        self.watch_hscroll.offset = self
            .watch_hscroll
            .offset
            .clamp(0.0, self.watch_hscroll.max_scroll());
        let mut cx = px - self.watch_hscroll.offset;
        let strip_clip = self.painter.push_clip(strip);
        for (i, p) in programs.iter().enumerate() {
            let pill_w = (p.name.len() as f32 * 7.5 + 36.0).clamp(88.0, 180.0);
            if cx + pill_w < strip.x || cx > strip.x + strip.w {
                cx += pill_w + 6.0;
                continue;
            }
            let pr = Rect::new(cx, py, pill_w, 26.0);
            let active = i == prog_idx;
            widgets::draw_card_frame(
                &self.painter,
                pr,
                6.0,
                if active { t.panel } else { t.track },
                if active { t.border_strong } else { t.border },
            );
            self.painter.fill_circle(
                pr.x + 10.0,
                pr.y + 13.0,
                3.0,
                &if p.watching { t.accent } else { t.text_3 },
            );
            self.painter.draw_text(
                &p.name,
                Rect::new(pr.x + 18.0, pr.y, pr.w - 24.0, 26.0),
                FontStyle::Small,
                TextAlign::Left,
                &if active { t.text_1 } else { t.text_2 },
            );
            if let Some(rect) = pr.intersect(strip) {
                self.hit_regions.push(HitRegion {
                    rect,
                    action: UiAction::SelectWatchProgram(i),
                });
            }
            cx += pill_w + 6.0;
        }

        drop(strip_clip);
        self.watch_hscroll.draw(&self.painter, t);

        let action_r = Rect::new(px + pw - 82.0, py, 82.0, 26.0);
        let (label, action) = if prog.watching {
            (
                "停止观察",
                UiAction::StopWatchProgram(self.watch_program_key.clone()),
            )
        } else {
            (
                "移除记录",
                UiAction::RemoveWatchProgram(self.watch_program_key.clone()),
            )
        };
        self.draw_outline_btn(action_r, label, false, true, action);

        let runs = &prog.runs;
        if runs.is_empty() {
            let empty_r = Rect::new(px, py + 40.0, pw, (right_r.h - 120.0).max(120.0));
            widgets::draw_empty_state(
                &self.painter,
                &t,
                empty_r,
                if prog.watching {
                    "等待进程启动后记录"
                } else {
                    "暂无观察记录，可移除此程序"
                },
                None,
                Some(12.0),
            );
            return;
        }

        let run_idx = self.watch_selected_run.min(runs.len() - 1);
        let run = &runs[run_idx];

        // Metric selector for watch chart
        let m_items = [
            ("CPU", WatchMetric::Cpu),
            ("内存", WatchMetric::Memory),
            ("GPU", WatchMetric::Gpu),
            ("磁盘", WatchMetric::Disk),
            ("线程", WatchMetric::Threads),
            ("句柄", WatchMetric::Handles),
        ];
        let my = py + 46.0;
        let mw = ((pw - (m_items.len() - 1) as f32 * 4.0) / m_items.len() as f32).min(46.0);
        for (i, &(lbl, m)) in m_items.iter().enumerate() {
            let mr = Rect::new(px + i as f32 * (mw + 4.0), my, mw, 24.0);
            widgets::draw_filter_pill(
                &self.painter,
                &t,
                self.hover_pos,
                false,
                &mut self.hit_regions,
                mr,
                lbl,
                self.watch_metric == m,
                widgets::FilterPillStyle::TrackChip { radius: 5.0 },
                FontStyle::Small,
                UiAction::SetWatchMetric(m),
            );
        }

        let watch_key = (
            run.run_id,
            run.pid,
            run.create_time,
            self.watch_metric,
            state.process_watch.sample_revision(),
        );
        if self.watch_cache_key != Some(watch_key) {
            self.watch_cache_key = Some(watch_key);
            self.watch_run_times.clear();
            self.watch_run_times.extend(
                runs.iter()
                    .map(|run| format_unix_local(run.started_at_secs)),
            );
            self.watch_revision = self.watch_revision.wrapping_add(1);
            self.watch_series.clear();
            for s in &run.samples {
                let val = match self.watch_metric {
                    WatchMetric::Cpu => s.cpu_percent,
                    WatchMetric::Memory => s.memory_bytes as f32 / (1024.0 * 1024.0),
                    WatchMetric::Gpu => s.gpu_percent,
                    WatchMetric::Disk => s.disk_bytes_per_sec as f32 / 1024.0,
                    WatchMetric::Threads => s.threads as f32,
                    WatchMetric::Handles => s.handles as f32,
                };
                self.watch_series.push(val);
            }
        }
        let max_val = match self.watch_metric {
            WatchMetric::Cpu | WatchMetric::Gpu => 100.0,
            _ => (self.watch_series.iter().copied().fold(0.0_f32, f32::max) * 1.15).max(1.0),
        };

        let chart_y = my + 32.0;
        let chart_h = 150.0;
        let chart_r = Rect::new(px, chart_y, pw, chart_h);
        widgets::draw_card_frame(&self.painter, chart_r, 10.0, t.panel, t.border);
        if !self.watch_series.is_empty() {
            let plot_r = Rect::new(
                chart_r.x + 12.0,
                chart_r.y + 10.0,
                (chart_r.w - 24.0).max(40.0),
                (chart_r.h - 20.0).max(20.0),
            );
            let mkind = match self.watch_metric {
                WatchMetric::Cpu | WatchMetric::Threads | WatchMetric::Handles => MetricKind::Cpu,
                WatchMetric::Memory => MetricKind::Memory,
                WatchMetric::Gpu => MetricKind::Gpu,
                WatchMetric::Disk => MetricKind::Disk,
            };
            let stroke_col = t.metric_color(mkind);
            let mut fill_col = stroke_col;
            fill_col.a = 0.14;
            self.painter.draw_area_chart(
                2,
                self.watch_revision,
                plot_r,
                &self.watch_series,
                max_val,
                ChartColors {
                    stroke: stroke_col,
                    fill: fill_col,
                    grid: t.border,
                },
            );
        }

        // Run comparison strip
        let stats = run.stats();
        let cmp_run = self
            .watch_compare_run
            .filter(|&ci| ci < runs.len() && ci != run_idx)
            .map(|ci| &runs[ci]);
        let cmp_y = chart_r.y + chart_r.h + 10.0;
        let cmp_h = 56.0;
        let cmp_r = Rect::new(px, cmp_y, pw, cmp_h);
        widgets::draw_card_frame(&self.painter, cmp_r, 9.0, t.panel, t.border);

        let mut cbuf = std::mem::take(&mut self.label_buf);
        let line1 = format_text(
            &mut cbuf,
            format_args!(
                "实例 #{} (PID {}) · CPU 峰 {:.1}% / 均 {:.1}% · 内存 峰 {}M / 均 {}M · GPU 峰 {:.1}% · 线程/句柄 峰 {}/{}",
                run.run_id,
                run.pid,
                Fixed::new(stats.peak_cpu),
                Fixed::new(stats.avg_cpu),
                stats.peak_memory_bytes / (1024 * 1024),
                stats.avg_memory_bytes / (1024 * 1024),
                Fixed::new(stats.peak_gpu),
                stats.peak_threads,
                stats.peak_handles,
            ),
        );
        self.painter.draw_text(
            line1,
            Rect::new(cmp_r.x + 10.0, cmp_r.y + 8.0, cmp_r.w - 20.0, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            &t.text_1,
        );
        if let Some(cr) = cmp_run {
            let cs = cr.stats();
            let line2 = format_text(
                &mut cbuf,
                format_args!(
                    "对比实例 #{} (PID {}) · CPU 峰 {:.1}% / 均 {:.1}% · 内存 峰 {}M / 均 {}M · GPU 峰 {:.1}% · 线程/句柄 峰 {}/{}",
                    cr.run_id,
                    cr.pid,
                    Fixed::new(cs.peak_cpu),
                    Fixed::new(cs.avg_cpu),
                    cs.peak_memory_bytes / (1024 * 1024),
                    cs.avg_memory_bytes / (1024 * 1024),
                    Fixed::new(cs.peak_gpu),
                    cs.peak_threads,
                    cs.peak_handles,
                ),
            );
            self.painter.draw_text(
                line2,
                Rect::new(cmp_r.x + 10.0, cmp_r.y + 30.0, cmp_r.w - 20.0, 16.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_2,
            );
        } else {
            self.painter.draw_text(
                "点击下方其他实例的「对比」按钮可对比两次运行的峰值与均值",
                Rect::new(cmp_r.x + 10.0, cmp_r.y + 30.0, cmp_r.w - 20.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
        }
        self.label_buf = cbuf;

        // Run instances list
        let runs_y = cmp_r.y + cmp_r.h + 10.0;
        let runs_h = (right_r.y + right_r.h - runs_y - 10.0).max(50.0);
        let runs_r = Rect::new(px, runs_y, pw, runs_h);
        self.list_scroll.viewport = runs_r;
        let row_h = 36.0;
        let row_gap = 5.0;
        let content_h = runs.len() as f32 * (row_h + row_gap);
        self.list_scroll.content_h = content_h;
        let max_scroll = (content_h - runs_r.h).max(0.0);
        self.list_scroll.offset = self.list_scroll.offset.clamp(0.0, max_scroll);

        let _clip = self.painter.push_clip(runs_r);
        let hit_start = self.hit_regions.len();
        for (idx, r_item) in runs.iter().enumerate().rev() {
            let disp_idx = runs.len() - 1 - idx;
            let ry = runs_r.y + disp_idx as f32 * (row_h + row_gap) - self.list_scroll.offset;
            if ry + row_h < runs_r.y || ry > runs_r.y + runs_r.h {
                continue;
            }
            let rr = Rect::new(runs_r.x, ry, runs_r.w, row_h);
            let selected = idx == run_idx;
            let hovered = !overlay_open && rr.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.fill_rounded_rect(
                rr,
                7.0,
                &if selected {
                    t.selected
                } else if hovered {
                    t.hover
                } else {
                    t.panel
                },
            );
            self.painter.stroke_rounded_rect(
                rr,
                7.0,
                1.0,
                &if selected { t.border_strong } else { t.border },
            );
            let rs = r_item.stats();
            let started = &self.watch_run_times[idx];
            let status = if r_item.ended {
                "已结束"
            } else {
                "运行中"
            };
            let mut rbuf = std::mem::take(&mut self.label_buf);
            let rtxt = format_text(
                &mut rbuf,
                format_args!(
                    "实例 #{} · PID {} · {status} · {started} · CPU 峰 {:.1}% · 内存 峰 {}M",
                    r_item.run_id,
                    r_item.pid,
                    Fixed::new(rs.peak_cpu),
                    rs.peak_memory_bytes / (1024 * 1024),
                ),
            );
            self.painter.draw_text(
                rtxt,
                Rect::new(rr.x + 10.0, rr.y, (rr.w - 86.0).max(80.0), row_h),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_1,
            );
            self.label_buf = rbuf;
            self.hit_regions.push(HitRegion {
                rect: Rect::new(rr.x, rr.y, (rr.w - 68.0).max(60.0), row_h),
                action: UiAction::SelectWatchRun(idx),
            });

            if !selected {
                let is_cmp = self.watch_compare_run == Some(idx);
                let cmp_btn = Rect::new(rr.x + rr.w - 62.0, rr.y + 6.0, 54.0, 24.0);
                self.draw_outline_btn(
                    cmp_btn,
                    if is_cmp { "取消对比" } else { "对比" },
                    is_cmp,
                    false,
                    UiAction::SelectWatchCompareRun(if is_cmp { None } else { Some(idx) }),
                );
            }
        }
        drop(_clip);
        self.clip_regions_since(
            hit_start,
            self.dbl_regions.len(),
            self.rclick_regions.len(),
            runs_r,
        );
    }
}
