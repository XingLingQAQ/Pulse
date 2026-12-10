//! History telemetry panel rendered inside Performance > History.

use crate::painter::{ChartColors, FontStyle, Rect, TextAlign};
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

    pub(crate) fn zoom_history_at(&mut self, cursor_x: f32, wheel_steps: f32) -> bool {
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
        let t = self.theme;
        let overlay_open = self.any_overlay_open();

        let panel_clip = right_r;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(right_r);
        let stacked_header = pw < 360.0;
        // Keep the view switch below the title on narrow panels.
        let view_items = [
            ("系统历史", HistoryViewMode::System),
            ("30 天热力图", HistoryViewMode::Heatmap30d),
            ("进程观察", HistoryViewMode::ProcessWatch),
        ];
        let v_pad = 3.0;
        let v_gap = 2.0;
        let v_w = ((pw - 10.0) / 3.0).min(78.0);
        let view_track_w = v_w * 3.0 + v_gap * 2.0 + v_pad * 2.0;
        let view_track_r = Rect::new(
            (px + pw - view_track_w).round(),
            (right_r.y + if stacked_header { 48.0 } else { 18.0 }).round(),
            view_track_w,
            28.0,
        );
        let title_w = (view_track_r.x - px - 12.0).max(90.0);
        self.painter.draw_text(
            "历史记录",
            Rect::new(px, right_r.y + 18.0, title_w, 24.0),
            FontStyle::Brand,
            TextAlign::Left,
            &t.text_1,
        );

        self.painter.fill_rounded_rect(view_track_r, 7.0, &t.track);
        self.painter
            .stroke_rounded_rect(view_track_r, 7.0, 1.0, &t.border);
        let v_seg_h = (view_track_r.h - v_pad * 2.0).round();
        for (i, &(label, mode)) in view_items.iter().enumerate() {
            let sr = Rect::new(
                (view_track_r.x + v_pad + i as f32 * (v_w + v_gap)).round(),
                (view_track_r.y + v_pad).round(),
                v_w,
                v_seg_h,
            );
            let active = self.history_view_mode == mode;
            let hovered = !overlay_open && sr.contains(self.hover_pos.0, self.hover_pos.1);
            if active {
                self.painter.fill_rounded_rect(sr, 5.0, &t.panel);
                self.painter
                    .stroke_rounded_rect(sr, 5.0, 1.0, &t.border_strong);
            } else if hovered {
                self.painter.fill_rounded_rect(sr, 5.0, &t.hover);
            }
            self.painter.draw_text(
                label,
                sr,
                FontStyle::Small,
                TextAlign::Center,
                &if active { t.text_1 } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: sr,
                action: UiAction::SetHistoryViewMode(mode),
            });
        }

        let right_r = if stacked_header {
            Rect::new(right_r.x, right_r.y + 32.0, right_r.w, right_r.h - 32.0)
        } else {
            right_r
        };
        let body_clip = Rect::new(
            right_r.x,
            right_r.y + 50.0,
            right_r.w,
            (right_r.h - 50.0).max(0.0),
        );
        let body_hits = self.hit_regions.len();
        let body_dbl = self.dbl_regions.len();
        let body_rclick = self.rclick_regions.len();
        let _body_clip = self.painter.push_clip(body_clip);
        match self.history_view_mode {
            HistoryViewMode::System => self.draw_history_system(right_r, px, pw, overlay_open),
            HistoryViewMode::Heatmap30d => self.draw_history_heatmap(right_r, px, pw, overlay_open),
            HistoryViewMode::ProcessWatch => {
                self.draw_history_watch(right_r, px, pw, overlay_open, state);
            }
        }
        drop(_body_clip);
        self.clip_regions_since(body_hits, body_dbl, body_rclick, body_clip);
        self.clip_regions_since(hit_start, dbl_start, rclick_start, panel_clip);
    }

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

        let metric_items = [
            ("CPU", HistoryMetric::Cpu),
            ("内存", HistoryMetric::Memory),
            ("磁盘", HistoryMetric::Disk),
            ("网络", HistoryMetric::Network),
        ];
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

        self.painter
            .fill_rounded_rect(metric_track_r, 7.0, &t.track);
        self.painter
            .stroke_rounded_rect(metric_track_r, 7.0, 1.0, &t.border);
        let seg_h = (metric_track_r.h - seg_pad * 2.0).round();
        for (i, &(label, metric)) in metric_items.iter().enumerate() {
            let sr = Rect::new(
                (metric_track_r.x + seg_pad + i as f32 * (m_seg_w + seg_gap)).round(),
                (metric_track_r.y + seg_pad).round(),
                m_seg_w,
                seg_h,
            );
            let active = self.history_metric == metric;
            let hovered = !overlay_open && sr.contains(self.hover_pos.0, self.hover_pos.1);
            if active {
                self.painter.fill_rounded_rect(sr, 5.0, &t.panel);
                self.painter
                    .stroke_rounded_rect(sr, 5.0, 1.0, &t.border_strong);
            } else if hovered {
                self.painter.fill_rounded_rect(sr, 5.0, &t.hover);
            }
            self.painter.draw_text(
                label,
                sr,
                FontStyle::Small,
                TextAlign::Center,
                &if active { t.text_1 } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: sr,
                action: UiAction::SetHistoryMetric(metric),
            });
        }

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
        self.painter.fill_rounded_rect(chart_r, 12.0, &t.panel);
        self.painter
            .stroke_rounded_rect(chart_r, 12.0, 1.0, &t.border);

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

        let sw = ((pw - 30.0) / 4.0).max(40.0);
        let cur_label = if hover_idx.is_some() || self.history_pinned_idx.is_some() {
            "选中时刻"
        } else {
            "当前值"
        };
        for (i, (k, v)) in [cur_label, "平均值", "峰值", "最低值"]
            .into_iter()
            .zip(self.history_summary_text.iter())
            .enumerate()
        {
            let sx = px + i as f32 * (sw + 10.0);
            let tile = Rect::new(sx, stats_y, sw, stat_h);
            self.painter.fill_rounded_rect(tile, 9.0, &t.panel);
            self.painter.stroke_rounded_rect(tile, 9.0, 1.0, &t.border);
            self.painter.draw_text(
                k,
                Rect::new(sx + 12.0, stats_y + 10.0, sw - 24.0, 14.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            self.painter.draw_text(
                v,
                Rect::new(sx + 12.0, stats_y + 28.0, sw - 24.0, 20.0),
                FontStyle::Mono,
                TextAlign::Left,
                &t.text_1,
            );
        }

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
            self.painter.fill_rounded_rect(tr, 8.0, &t.panel);
            self.painter.stroke_rounded_rect(tr, 8.0, 1.0, &t.border);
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
        self.painter.fill_rounded_rect(card_r, 12.0, &t.panel);
        self.painter
            .stroke_rounded_rect(card_r, 12.0, 1.0, &t.border);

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
            self.painter.fill_rounded_rect(list_r, 10.0, &t.panel);
            self.painter
                .stroke_rounded_rect(list_r, 10.0, 1.0, &t.border);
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
            self.painter
                .fill_rounded_rect(rr, 8.0, &if hovered { t.hover } else { t.panel });
            self.painter.stroke_rounded_rect(rr, 8.0, 1.0, &t.border);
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
            self.painter.fill_rounded_rect(empty_r, 12.0, &t.panel);
            self.painter
                .stroke_rounded_rect(empty_r, 12.0, 1.0, &t.border);
            self.painter.draw_text(
                "尚未观察任何进程 · 在进程列表右键菜单或详情「概览」中点击「观察进程」即可跨次运行记录指标",
                empty_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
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
            self.painter
                .fill_rounded_rect(pr, 6.0, &if active { t.panel } else { t.track });
            self.painter.stroke_rounded_rect(
                pr,
                6.0,
                1.0,
                &if active { t.border_strong } else { t.border },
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
            self.painter.fill_rounded_rect(empty_r, 12.0, &t.panel);
            self.painter
                .stroke_rounded_rect(empty_r, 12.0, 1.0, &t.border);
            self.painter.draw_text(
                if prog.watching {
                    "等待进程启动后记录"
                } else {
                    "暂无观察记录，可移除此程序"
                },
                empty_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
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
            let active = self.watch_metric == m;
            self.painter
                .fill_rounded_rect(mr, 5.0, &if active { t.panel } else { t.track });
            self.painter.stroke_rounded_rect(
                mr,
                5.0,
                1.0,
                &if active { t.border_strong } else { t.border },
            );
            self.painter.draw_text(
                lbl,
                mr,
                FontStyle::Small,
                TextAlign::Center,
                &if active { t.text_1 } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: mr,
                action: UiAction::SetWatchMetric(m),
            });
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
        self.painter.fill_rounded_rect(chart_r, 10.0, &t.panel);
        self.painter
            .stroke_rounded_rect(chart_r, 10.0, 1.0, &t.border);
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
        self.painter.fill_rounded_rect(cmp_r, 9.0, &t.panel);
        self.painter.stroke_rounded_rect(cmp_r, 9.0, 1.0, &t.border);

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
