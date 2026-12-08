//! History telemetry panel rendered inside Performance > History.

use crate::painter::{ChartColors, FontStyle, Rect, TextAlign};
use crate::theme::{MetricKind, ThemeMode};
use crate::*;
use velt_core::{format_unix_local, now_unix_secs, summarize_history};

impl VeltUi {
    pub(crate) fn draw_history_panel(&mut self, right_r: Rect, px: f32, pw: f32) {
        let t = self.theme;
        let seg1_w = 64.0;
        let seg2_w = 56.0;
        let track_w = seg1_w + seg2_w + 8.0;
        let seg_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
        let track_r = Rect::new((px + pw - track_w).round(), seg_y, track_w, 28.0);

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
            (track_r.x - metric_track_w - 10.0).round(),
            seg_y,
            metric_track_w,
            28.0,
        );

        let now = now_unix_secs();
        let window_secs = if self.history_window_7d {
            SEVEN_DAYS_SECS
        } else {
            ONE_DAY_SECS
        };
        let cutoff = now.saturating_sub(window_secs);
        let key = (
            self.history_points.len(),
            now / 60,
            self.history_window_7d,
            self.history_metric,
        );
        let history_changed = self.history_cache_key != Some(key);
        if history_changed {
            self.history_start = self
                .history_points
                .partition_point(|p| p.timestamp_secs < cutoff);
            let points = &self.history_points[self.history_start..];
            self.history_summary = summarize_history(&points.iter().collect::<Vec<_>>());
            self.history_cpu.clear();
            for point in points {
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

        let pts_len = self.history_points.len().saturating_sub(self.history_start);
        let title_w = (metric_track_r.x - px - 12.0).max(90.0);
        self.painter.draw_text(
            "历史记录",
            Rect::new(px, right_r.y + 20.0, title_w, 24.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        let mut sub_buf = std::mem::take(&mut self.label_buf);
        let win_label = if self.history_window_7d {
            "7 天"
        } else {
            "24 小时"
        };
        let sub_text = format_text(
            &mut sub_buf,
            format_args!("最近 {win_label} · {pts_len} 条记录"),
        );
        self.painter.draw_text(
            sub_text,
            Rect::new(px, right_r.y + 46.0, title_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.label_buf = sub_buf;

        self.painter.fill_rounded_rect(metric_track_r, 7.0, t.track);
        self.painter
            .stroke_rounded_rect(metric_track_r, 7.0, 1.0, t.border);
        let overlay_open = self.any_overlay_open();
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
                self.painter.fill_rounded_rect(sr, 5.0, t.panel);
                self.painter
                    .stroke_rounded_rect(sr, 5.0, 1.0, t.border_strong);
            } else if hovered {
                self.painter.fill_rounded_rect(sr, 5.0, t.hover);
            }
            self.painter.draw_text(
                label,
                sr,
                FontStyle::Small,
                TextAlign::Center,
                if active { t.text_1 } else { t.text_3 },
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

        let chart_y = right_r.y + 78.0;
        let chart_h = (right_r.h - 78.0 - 160.0).clamp(150.0, 320.0);
        let chart_r = Rect::new(px, chart_y, pw, chart_h);
        self.list_scroll.viewport = chart_r;
        self.painter.fill_rounded_rect(chart_r, 12.0, t.panel);
        self.painter
            .stroke_rounded_rect(chart_r, 12.0, 1.0, t.border);

        if pts_len == 0 {
            self.painter.draw_text(
                "每 60 秒自动记录一条资源快照（持久化至 %APPDATA%\\Velt\\history.bin）",
                chart_r,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
            return;
        }

        let axis_w = 48.0;
        let plot_r = Rect::new(
            chart_r.x + 12.0 + axis_w,
            chart_r.y + 12.0,
            (chart_r.w - 24.0 - axis_w).max(40.0),
            (chart_r.h - 24.0).max(20.0),
        );
        self.history_plot = plot_r;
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
        self.painter.draw_area_chart(
            1,
            self.history_revision,
            plot_r,
            &self.history_cpu,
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
                format_text(&mut axis_buf, format_args!("{v:.0}%"))
            } else {
                format_text(&mut axis_buf, format_args!("{v:.1}M"))
            };
            self.painter.draw_text(
                lbl,
                Rect::new(chart_r.x + 8.0, y_off, axis_w - 4.0, 14.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_3,
            );
        }
        self.label_buf = axis_buf;

        self.hit_regions.push(HitRegion {
            rect: chart_r,
            action: UiAction::TogglePinHistoryPoint,
        });

        let hover_idx = if !overlay_open && plot_r.contains(self.hover_pos.0, self.hover_pos.1) {
            if pts_len <= 1 {
                Some(0)
            } else {
                let norm = ((self.hover_pos.0 - plot_r.x) / plot_r.w.max(1.0)).clamp(0.0, 1.0);
                Some((norm * (pts_len - 1) as f32).round() as usize)
            }
        } else {
            None
        };
        self.history_hover_idx = hover_idx;
        let active_idx = hover_idx
            .or(self.history_pinned_idx.filter(|&i| i < pts_len))
            .unwrap_or(pts_len - 1);

        if pts_len >= 2 {
            let step_x = plot_r.w / (pts_len - 1).max(1) as f32;
            let cx = (plot_r.x + active_idx as f32 * step_x).round() + 0.5;
            self.painter
                .draw_line(cx, plot_r.y, cx, plot_r.y + plot_r.h, 1.0, t.border_strong);
            let pad_y = 10.0;
            let usable_h = (plot_r.h - pad_y * 2.0).max(1.0);
            let val_y = plot_r.y + plot_r.h
                - pad_y
                - (self.history_cpu[active_idx] / chart_max).clamp(0.0, 1.0) * usable_h;
            self.painter.fill_circle(cx, val_y, 4.0, stroke_col);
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
                    format!("{v:.1}%")
                } else {
                    format!("{v:.2} MB/s")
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
                        format_args!("{:.1}% · {}M", tp.cpu_percent, tp.memory_mb),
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
            self.painter.fill_rounded_rect(tile, 9.0, t.panel);
            self.painter.stroke_rounded_rect(tile, 9.0, 1.0, t.border);
            self.painter.draw_text(
                k,
                Rect::new(sx + 12.0, stats_y + 10.0, sw - 24.0, 14.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                v,
                Rect::new(sx + 12.0, stats_y + 28.0, sw - 24.0, 20.0),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_1,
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
            t.text_3,
        );

        let pill_y = top_y + 20.0;
        let card_w = ((pw - 32.0) / 5.0).max(70.0);
        for (i, (title, sub)) in self.history_top_text.iter().enumerate() {
            let tr = Rect::new(px + i as f32 * (card_w + 8.0), pill_y, card_w, 42.0);
            self.painter.fill_rounded_rect(tr, 8.0, t.panel);
            self.painter.stroke_rounded_rect(tr, 8.0, 1.0, t.border);
            self.painter.draw_text(
                title,
                Rect::new(tr.x + 8.0, tr.y + 4.0, (tr.w - 16.0).max(16.0), 18.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                sub,
                Rect::new(tr.x + 8.0, tr.y + 22.0, (tr.w - 16.0).max(16.0), 16.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
        }
    }
}
