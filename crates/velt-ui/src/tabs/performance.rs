//! Performance tab: CPU, memory, disk, network, and GPU telemetry views.

use crate::painter::{ChartColors, FontStyle, Rect, TextAlign};
use crate::theme::{MetricKind, ThemeMode};
use crate::*;
use velt_state::AppState;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MemoryCompositionLayout {
    pub(crate) active_used_bytes: u64,
    pub(crate) compressed_bytes: u64,
    pub(crate) cache_bytes: u64,
    pub(crate) avail_bytes: u64,
    pub(crate) active_used_ratio: f32,
    pub(crate) compressed_ratio: f32,
    pub(crate) cache_ratio: f32,
}

pub(crate) fn compute_memory_composition(
    total_bytes: u64,
    used_bytes: u64,
    compressed_bytes: u64,
    cache_bytes: u64,
) -> MemoryCompositionLayout {
    if total_bytes == 0 {
        return MemoryCompositionLayout {
            active_used_bytes: 0,
            compressed_bytes: 0,
            cache_bytes: 0,
            avail_bytes: 0,
            active_used_ratio: 0.0,
            compressed_ratio: 0.0,
            cache_ratio: 0.0,
        };
    }
    let used = used_bytes.min(total_bytes);
    let compressed = compressed_bytes.min(used);
    let active_used = used.saturating_sub(compressed);
    let avail = total_bytes.saturating_sub(used);
    // SystemCache overlaps used and available pages; it is informational, not a segment.
    let cache = cache_bytes.min(total_bytes);
    let total_f = total_bytes as f32;
    let active_used_ratio = (active_used as f32 / total_f).clamp(0.0, 1.0);
    let compressed_ratio = (compressed as f32 / total_f).clamp(0.0, 1.0 - active_used_ratio);
    let cache_ratio = 0.0;
    MemoryCompositionLayout {
        active_used_bytes: active_used,
        compressed_bytes: compressed,
        cache_bytes: cache,
        avail_bytes: avail,
        active_used_ratio,
        compressed_ratio,
        cache_ratio,
    }
}

fn memory_bar_segments(bar: Rect, ratios: [f32; 3]) -> [Rect; 3] {
    let mut ratio = 0.0_f32;
    let mut end = 0.0_f32;
    ratios.map(|part| {
        let start = end;
        ratio = (ratio + part.max(0.0)).min(1.0);
        end = (bar.w * ratio).round().min(bar.w);
        let gap = if start > 0.0 {
            (end - start).min(1.0)
        } else {
            0.0
        };
        Rect::new(
            bar.x + start + gap,
            bar.y,
            (end - start - gap).max(0.0),
            bar.h,
        )
    })
}

impl VeltUi {
    #[inline(never)]
    pub(crate) fn draw_performance_tab(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let left_w = 204.0;
        let left_r = Rect::new(r.x, r.y, left_w, r.h);
        let right_r = Rect::new(r.x + left_w, r.y, (r.w - left_w).max(200.0), r.h);

        let div_x = (left_r.x + left_r.w).round() - 0.5;
        self.painter
            .draw_line(div_x, left_r.y, div_x, left_r.y + left_r.h, 1.0, &t.border);

        let has_npu = state
            .latest
            .as_ref()
            .is_some_and(|s| !s.summary.npus.is_empty());
        if !has_npu && self.active_metric == PerfMetric::Npu {
            self.active_metric = PerfMetric::Cpu;
        }

        let text_key = (
            state.view_rev,
            self.active_metric,
            self.history_window_7d,
            self.history_points.len(),
            self.sample_interval_ms,
            self.byte_unit,
        );
        let text_changed = self.perf_text_key != Some(text_key);
        if text_changed {
            let (cpu_v, cpu_sub, mem_v, mem_sub, dsk_v, net_v, net_sub, gpu_v, gpu_sub) =
                if let Some(snap) = &state.latest {
                    let s = &snap.summary;
                    let mem_pct = if s.memory_total_bytes == 0 {
                        0.0
                    } else {
                        s.memory_used_bytes as f64 / s.memory_total_bytes as f64 * 100.0
                    };
                    let gpu_v = if s.telemetry_pending {
                        "待采样".to_owned()
                    } else if s.gpu_name.is_empty() {
                        "—".to_owned()
                    } else {
                        format!("{:.0}%", Fixed::new(s.gpu_utilization_percent))
                    };
                    let gpu_sub = if s.telemetry_pending {
                        "初始化中".to_owned()
                    } else if s.gpu_name.is_empty() {
                        "无独立 GPU".to_owned()
                    } else {
                        s.gpu_name.clone()
                    };
                    (
                        format!("{:.0}%", Fixed::new(s.total_cpu_percent)),
                        format!(
                            "{:.2} GHz · {} 核",
                            Fixed::new(s.cpu_mhz as f64 / 1000.0),
                            s.logical_cpus
                        ),
                        format!("{mem_pct:.0}%", mem_pct = Fixed::new(mem_pct)),
                        format!(
                            "{} / {}",
                            format_mem_unit(s.memory_used_bytes, self.byte_unit),
                            format_mem_unit(s.memory_total_bytes, self.byte_unit),
                        ),
                        if s.disk_throughput_available {
                            format_rate_unit(s.disk_total_bytes_per_sec, self.byte_unit)
                        } else {
                            "—".to_owned()
                        },
                        format_rate_mbps(
                            state
                                .active_net_history()
                                .map_or(0.0, |h| (h.rx.latest() + h.tx.latest()) as f64),
                            self.byte_unit,
                            1,
                        ),
                        if let Some(adapter) = state.active_net_adapter() {
                            adapter.name.clone()
                        } else if state.selected_net_adapter.is_some() {
                            "所选网卡已断开".to_owned()
                        } else {
                            "全部活动网卡".to_owned()
                        },
                        gpu_v,
                        gpu_sub,
                    )
                } else {
                    (
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                    )
                };

            let hist_sub = if self.history_points.is_empty() {
                "每 60s 记录".to_owned()
            } else {
                format!("{} 条记录", self.history_points.len())
            };
            let hist_card = (
                PerfMetric::History,
                "历史记录",
                if self.history_window_7d {
                    "7 天".to_owned()
                } else {
                    "24 小时".to_owned()
                },
                hist_sub,
            );
            if has_npu {
                let npu = state
                    .latest
                    .as_ref()
                    .and_then(|s| state.active_npu(&s.summary));
                let npu_v = npu.map_or_else(
                    || "0%".to_owned(),
                    |n| format!("{:.0}%", Fixed::new(n.utilization_percent)),
                );
                let npu_sub = npu.map_or_else(String::new, |n| n.name.clone());
                self.perf_cards = Some((
                    [
                        (PerfMetric::Cpu, "CPU", cpu_v, cpu_sub),
                        (PerfMetric::Memory, "内存", mem_v, mem_sub),
                        (PerfMetric::Disk, "磁盘", dsk_v, "物理磁盘总吞吐".to_owned()),
                        (PerfMetric::Network, "网络", net_v, net_sub),
                        (PerfMetric::Gpu, "GPU", gpu_v, gpu_sub),
                        (PerfMetric::Npu, "NPU", npu_v, npu_sub),
                        hist_card,
                    ],
                    7,
                ));
            } else {
                self.perf_cards = Some((
                    [
                        (PerfMetric::Cpu, "CPU", cpu_v, cpu_sub),
                        (PerfMetric::Memory, "内存", mem_v, mem_sub),
                        (PerfMetric::Disk, "磁盘", dsk_v, "物理磁盘总吞吐".to_owned()),
                        (PerfMetric::Network, "网络", net_v, net_sub),
                        (PerfMetric::Gpu, "GPU", gpu_v, gpu_sub),
                        hist_card.clone(),
                        hist_card,
                    ],
                    6,
                ));
            }
        }
        let Some((cards, card_count)) = self.perf_cards.take() else {
            return;
        };
        let mut spark_buf = [0.0f32; 60];
        self.painter.draw_text(
            "硬件资源",
            Rect::new(left_r.x + 16.0, left_r.y + 10.0, left_w - 32.0, 14.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        let nav_r = Rect::new(
            left_r.x,
            left_r.y + 28.0,
            left_r.w,
            (left_r.h - 36.0).max(0.0),
        );
        self.perf_nav_scroll.viewport = nav_r;
        self.perf_nav_scroll.content_h = (card_count - 1) as f32 * 70.0 + 26.0 + 50.0;
        self.perf_nav_scroll
            .clamp(nav_r.h, self.perf_nav_scroll.content_h);
        let nav_hit_start = self.hit_regions.len();
        let nav_clip = self.painter.push_clip(nav_r);
        let mut cy = nav_r.y - self.perf_nav_scroll.offset;
        for (metric, title, val, sub) in &cards[..card_count] {
            if *metric == PerfMetric::History {
                let sep_y = (cy + 2.0).round() + 0.5;
                self.painter.draw_line(
                    left_r.x + 16.0,
                    sep_y,
                    left_r.x + left_w - 16.0,
                    sep_y,
                    1.0,
                    &t.border,
                );
                self.painter.draw_text(
                    "历史记录",
                    Rect::new(left_r.x + 16.0, cy + 8.0, left_w - 32.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                cy += 26.0;
            }
            let card_h = if *metric == PerfMetric::History {
                50.0
            } else {
                64.0
            };
            let cr = Rect::new(left_r.x + 12.0, cy, left_w - 24.0, card_h);
            let active = self.active_metric == *metric;
            let hovered = !self.run_modal_open
                && !self.context_menu.open
                && nav_r.contains(self.hover_pos.0, self.hover_pos.1)
                && cr.contains(self.hover_pos.0, self.hover_pos.1);
            let mkind = match metric {
                PerfMetric::Cpu => MetricKind::Cpu,
                PerfMetric::Memory => MetricKind::Memory,
                PerfMetric::Disk => MetricKind::Disk,
                PerfMetric::Network => MetricKind::Network,
                PerfMetric::Gpu => MetricKind::Gpu,
                PerfMetric::Npu => MetricKind::Npu,
                PerfMetric::History => MetricKind::History,
            };
            let metric_col = t.metric_color(mkind);
            if active {
                let soft_a = if t.mode == ThemeMode::Dark {
                    0.20
                } else {
                    0.13
                };
                self.painter
                    .fill_rounded_rect(cr, 9.0, &fade_color(metric_col, soft_a));
                self.painter
                    .stroke_rounded_rect(cr, 9.0, 1.5, &fade_color(metric_col, 0.55));
                self.painter.fill_circle(
                    cr.x + 12.0,
                    cr.y + 16.0,
                    6.0,
                    &fade_color(metric_col, 0.22),
                );
                self.painter
                    .fill_circle(cr.x + 12.0, cr.y + 16.0, 3.5, &metric_col);
            } else {
                self.painter
                    .fill_rounded_rect(cr, 9.0, &if hovered { t.hover } else { t.panel });
                self.painter.stroke_rounded_rect(cr, 9.0, 1.0, &t.border);
                self.painter
                    .fill_circle(cr.x + 12.0, cr.y + 16.0, 2.8, &t.text_3);
            }
            self.painter.draw_text(
                title,
                Rect::new(cr.x + 21.0, cr.y + 6.0, 62.0, 20.0),
                if active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Body
                },
                TextAlign::Left,
                &if active { metric_col } else { t.text_2 },
            );
            self.painter.draw_text(
                val,
                Rect::new(cr.x + 76.0, cr.y + 6.0, cr.w - 88.0, 20.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                &if active { metric_col } else { t.text_2 },
            );
            self.painter.draw_text(
                sub,
                Rect::new(cr.x + 12.0, cr.y + 26.0, cr.w - 24.0, 15.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            if *metric != PerfMetric::History {
                let (vals, max_v) = match metric {
                    PerfMetric::Cpu => (state.cpu_history.copy_values(&mut spark_buf), 100.0),
                    PerfMetric::Memory => (state.mem_history.copy_values(&mut spark_buf), 100.0),
                    PerfMetric::Disk => (state.disk_history.copy_values(&mut spark_buf), 50.0),
                    PerfMetric::Network => {
                        let values = if let Some(history) = state.active_net_history() {
                            let mut tx = [0.0; 60];
                            let len = history.rx.copy_values(&mut spark_buf).len();
                            for (rx, tx) in
                                spark_buf.iter_mut().zip(history.tx.copy_values(&mut tx))
                            {
                                *rx += tx;
                            }
                            &spark_buf[..len]
                        } else {
                            &[][..]
                        };
                        let peak = values.iter().copied().fold(0.0_f32, f32::max);
                        (values, network_chart_max(peak))
                    }
                    PerfMetric::Gpu => (state.gpu_history.copy_values(&mut spark_buf), 100.0),
                    PerfMetric::Npu => (
                        state.active_npu_history().copy_values(&mut spark_buf),
                        100.0,
                    ),
                    PerfMetric::History => (&[][..], 100.0),
                };
                let tail = if vals.len() > 20 {
                    &vals[vals.len() - 20..]
                } else {
                    vals
                };
                self.painter.draw_sparkline(
                    Rect::new(cr.x + 12.0, cr.y + 45.0, cr.w - 24.0, 13.0),
                    tail,
                    max_v,
                    1.4,
                    t.metric_color(mkind),
                );
            }
            self.hit_regions.push(HitRegion {
                rect: cr,
                action: UiAction::SelectMetric(*metric),
            });
            cy += card_h + 6.0;
        }

        drop(nav_clip);
        self.clip_regions_since(
            nav_hit_start,
            self.dbl_regions.len(),
            self.rclick_regions.len(),
            nav_r,
        );
        self.perf_nav_scroll.thumb = Rect::default();
        self.perf_nav_scroll
            .draw_scrollbar(&self.painter, t, self.hover_pos);
        self.perf_cards = Some((cards, card_count));
        let px = right_r.x + 26.0;
        let pw = (right_r.w - 52.0).max(120.0);
        if self.active_metric == PerfMetric::History {
            self.perf_text_key = Some(text_key);
            self.draw_history_panel(right_r, px, pw, state);
            return;
        }
        if text_changed {
            let mut series_buf = [0.0; 60];
            let (title, big_val, _, max_val, stats) = match self.active_metric {
                PerfMetric::Cpu => {
                    let vals = state.cpu_history.copy_values(&mut series_buf);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let title = s
                        .map(|x| format!("CPU · {}", x.cpu_name))
                        .unwrap_or_else(|| "CPU".to_owned());
                    let big = s
                        .map(|x| format!("{:.1}%", Fixed::new(x.total_cpu_percent)))
                        .unwrap_or_else(|| "—".to_owned());
                    let stats = if let Some(x) = s {
                        [
                            (
                                "当前估算频率",
                                format!("{:.2} GHz", Fixed::new(x.cpu_mhz as f64 / 1000.0)),
                            ),
                            (
                                "进程 / 线程",
                                format!("{} / {}", x.process_count, x.thread_count),
                            ),
                            ("句柄总数", format!("{}", x.handle_count)),
                            ("运行时间", format_uptime(x.uptime_secs)),
                        ]
                    } else {
                        [
                            ("当前估算频率", "—".into()),
                            ("进程 / 线程", "—".into()),
                            ("句柄总数", "—".into()),
                            ("运行时间", "—".into()),
                        ]
                    };
                    (title, big, vals, 100.0, stats)
                }
                PerfMetric::Memory => {
                    let vals = state.mem_history.copy_values(&mut series_buf);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let title = s
                        .map(|x| {
                            format!(
                                "内存 · {:.1} GB",
                                Fixed::new(
                                    x.memory_total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
                                )
                            )
                        })
                        .unwrap_or_else(|| "内存".to_owned());
                    let big = format!("{:.1}%", Fixed::new(state.mem_history.latest()));
                    let stats = if let Some(x) = s {
                        [
                            (
                                "使用中",
                                format_mem_unit(x.memory_used_bytes, self.byte_unit),
                            ),
                            (
                                "可用内存",
                                format_mem_unit(
                                    x.memory_total_bytes.saturating_sub(x.memory_used_bytes),
                                    self.byte_unit,
                                ),
                            ),
                            (
                                "已提交",
                                format!(
                                    "{} / {}",
                                    format_mem_unit(x.memory_committed_bytes, self.byte_unit),
                                    format_mem_unit(x.memory_commit_limit_bytes, self.byte_unit),
                                ),
                            ),
                            (
                                "占用率",
                                format!("{:.1}%", Fixed::new(state.mem_history.latest())),
                            ),
                        ]
                    } else {
                        [
                            ("使用中", "—".into()),
                            ("可用内存", "—".into()),
                            ("已提交", "—".into()),
                            ("占用率", "—".into()),
                        ]
                    };
                    (title, big, vals, 100.0, stats)
                }
                PerfMetric::Disk => {
                    let vals = state.active_disk_history().copy_values(&mut series_buf);
                    let peak = vals.iter().copied().fold(1.0_f32, f32::max);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let active_disk = s.and_then(|x| state.active_disk(x));
                    let big = if let Some(d) = active_disk {
                        if d.throughput_available {
                            format_rate_unit(
                                d.read_bytes_per_sec.saturating_add(d.write_bytes_per_sec),
                                self.byte_unit,
                            )
                        } else {
                            "—".to_owned()
                        }
                    } else if let Some(s) = s.filter(|s| s.disk_throughput_available) {
                        format_rate_unit(s.disk_total_bytes_per_sec, self.byte_unit)
                    } else {
                        "—".to_owned()
                    };
                    let title = if let Some(d) = active_disk {
                        format!("磁盘 · {}", d.instance)
                    } else if let Some(x) = s
                        && x.disks.len() == 1
                    {
                        format!("磁盘 · {}", x.disks[0].instance)
                    } else {
                        "物理磁盘 · 总吞吐".to_owned()
                    };
                    let stats = if let Some(d) = active_disk {
                        [
                            (
                                "活动时间",
                                if d.active_available {
                                    format!("{:.1}%", Fixed::new(d.active_percent))
                                } else {
                                    "—".to_owned()
                                },
                            ),
                            (
                                "读取",
                                if d.throughput_available {
                                    format_rate_unit(d.read_bytes_per_sec, self.byte_unit)
                                } else {
                                    "—".to_owned()
                                },
                            ),
                            (
                                "写入",
                                if d.throughput_available {
                                    format_rate_unit(d.write_bytes_per_sec, self.byte_unit)
                                } else {
                                    "—".to_owned()
                                },
                            ),
                            ("总吞吐", big.clone()),
                        ]
                    } else if let Some(x) = s {
                        let (read_sum, write_sum) = x.disks.iter().fold((0u64, 0u64), |acc, d| {
                            (
                                acc.0.saturating_add(d.read_bytes_per_sec),
                                acc.1.saturating_add(d.write_bytes_per_sec),
                            )
                        });
                        let read_str = if !x.disk_throughput_available {
                            "—".to_owned()
                        } else {
                            format_rate_unit(read_sum, self.byte_unit)
                        };
                        let write_str = if !x.disk_throughput_available {
                            "—".to_owned()
                        } else {
                            format_rate_unit(write_sum, self.byte_unit)
                        };
                        [
                            (
                                "活动时间",
                                if !x.disk_active_available {
                                    "—".to_owned()
                                } else {
                                    format!("{:.1}%", Fixed::new(x.disk_active_percent))
                                },
                            ),
                            ("读取", read_str),
                            ("写入", write_str),
                            ("总吞吐", big.clone()),
                        ]
                    } else {
                        [
                            ("活动时间", "—".into()),
                            ("读取", "—".into()),
                            ("写入", "—".into()),
                            ("总吞吐", "—".into()),
                        ]
                    };
                    (title, big, vals, (peak * 1.2).max(4.0), stats)
                }
                PerfMetric::Network => {
                    let history = state.active_net_history();
                    let vals = history.map_or(&[][..], |h| h.rx.copy_values(&mut series_buf));
                    let mut tx_buf = [0.0; 60];
                    let tx = history.map_or(&[][..], |h| h.tx.copy_values(&mut tx_buf));
                    let peak = vals.iter().chain(tx).copied().fold(0.0_f32, f32::max);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let adapter = state.active_net_adapter();
                    let title = if let Some(a) = adapter {
                        format!("网络 · {}", a.name)
                    } else if state.selected_net_adapter.is_some() {
                        "网络 · 所选网卡已断开".to_owned()
                    } else {
                        "网络 · 全部网卡".to_owned()
                    };
                    let rx_latest = history.map_or(0.0, |h| h.rx.latest());
                    let tx_latest = history.map_or(0.0, |h| h.tx.latest());
                    let big = format_rate_mbps((rx_latest + tx_latest) as f64, self.byte_unit, 1);
                    let stats = if let Some(x) = s {
                        let fourth = if state.selected_net_adapter.is_some() {
                            (
                                "链路速率",
                                format_link_speed(adapter.map_or(0, |a| a.link_speed_bps)),
                            )
                        } else {
                            ("活动网卡", format!("{} 个", x.net_adapters.len()))
                        };
                        [
                            (
                                "接收",
                                format_rate_mbps(rx_latest as f64, self.byte_unit, 2),
                            ),
                            (
                                "发送",
                                format_rate_mbps(tx_latest as f64, self.byte_unit, 2),
                            ),
                            ("60s 峰值", format_rate_mbps(peak as f64, self.byte_unit, 2)),
                            fourth,
                        ]
                    } else {
                        [
                            ("接收", "—".into()),
                            ("发送", "—".into()),
                            ("60s 峰值", "—".into()),
                            ("活动网卡", "—".into()),
                        ]
                    };
                    (title, big, vals, network_chart_max(peak), stats)
                }
                PerfMetric::Gpu => {
                    let vals = state.active_gpu_history().copy_values(&mut series_buf);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let active_gpu = s.and_then(|x| state.active_gpu(x));
                    let title = if let Some(g) = active_gpu {
                        format!("GPU · {}", g.name)
                    } else if let Some(x) = s
                        && !x.gpu_name.is_empty()
                    {
                        format!("GPU · {}", x.gpu_name)
                    } else {
                        "GPU · 未检测到独立适配器".to_owned()
                    };
                    let big = if s.is_some_and(|x| x.telemetry_pending) {
                        "待采样".to_owned()
                    } else if let Some(g) = active_gpu {
                        format!("{:.1}%", Fixed::new(g.utilization_percent))
                    } else if let Some(x) = s
                        && !x.gpu_name.is_empty()
                    {
                        format!("{:.1}%", Fixed::new(x.gpu_utilization_percent))
                    } else {
                        "—".to_owned()
                    };
                    let stats = if let Some(g) = active_gpu {
                        let vram_str = if g.vram_total_bytes > 0 {
                            format!(
                                "{} / {}",
                                format_mem_unit(g.vram_used_bytes, self.byte_unit),
                                format_mem_unit(g.vram_total_bytes, self.byte_unit),
                            )
                        } else {
                            format_mem_unit(g.vram_used_bytes, self.byte_unit)
                        };
                        let shared_str = format_mem_unit(g.shared_vram_used_bytes, self.byte_unit);
                        let nvml_str = match (g.temp_celsius, g.power_watts) {
                            (Some(temp), Some(w)) => {
                                format!("{temp}°C · {w:.0}W", w = Fixed::new(w))
                            }
                            (Some(temp), None) => format!("{temp}°C"),
                            (None, Some(w)) => format!("{w:.0}W", w = Fixed::new(w)),
                            (None, None) => "—".to_owned(),
                        };
                        let engine_peak = g
                            .engine_3d
                            .max(g.engine_copy)
                            .max(g.engine_video_encode)
                            .max(g.engine_video_decode);
                        [
                            ("专用显存", vram_str),
                            ("共享显存", shared_str),
                            ("温度 / 功耗", nvml_str),
                            (
                                "当前引擎峰值",
                                format!("{engine_peak:.1}%", engine_peak = Fixed::new(engine_peak)),
                            ),
                        ]
                    } else if let Some(x) = s {
                        let vram_str = if x.gpu_vram_total_bytes > 0 {
                            format!(
                                "{} / {}",
                                format_mem_unit(x.gpu_vram_used_bytes, self.byte_unit),
                                format_mem_unit(x.gpu_vram_total_bytes, self.byte_unit),
                            )
                        } else {
                            "—".to_owned()
                        };
                        [
                            ("专用显存", vram_str),
                            (
                                "共享显存",
                                format_mem_unit(x.gpu_shared_vram_used_bytes, self.byte_unit),
                            ),
                            ("温度 / 功耗", "—".to_owned()),
                            ("当前引擎峰值", big.clone()),
                        ]
                    } else {
                        [
                            ("专用显存", "—".into()),
                            ("共享显存", "—".into()),
                            ("温度 / 功耗", "—".into()),
                            ("当前引擎峰值", "—".into()),
                        ]
                    };
                    (title, big, vals, 100.0, stats)
                }
                PerfMetric::Npu => {
                    let vals = state.active_npu_history().copy_values(&mut series_buf);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let active_npu = s.and_then(|x| state.active_npu(x));
                    let npu_count = s.map_or(0, |x| x.npus.len());
                    let title = if let Some(n) = active_npu {
                        format!("NPU · {}", n.name)
                    } else {
                        "NPU".to_owned()
                    };
                    let util = active_npu.map_or(0.0, |n| n.utilization_percent);
                    let big = format!("{util:.0}%", util = Fixed::new(util));
                    let peak = vals.iter().copied().fold(0.0_f32, f32::max);
                    let avg = if vals.is_empty() {
                        0.0
                    } else {
                        vals.iter().sum::<f32>() / vals.len() as f32
                    };
                    let stats = [
                        ("当前利用率", format!("{util:.1}%", util = Fixed::new(util))),
                        ("60s 峰值", format!("{peak:.1}%", peak = Fixed::new(peak))),
                        ("60s 均值", format!("{avg:.1}%", avg = Fixed::new(avg))),
                        ("设备数量", format!("{npu_count} 个")),
                    ];
                    (title, big, vals, 100.0, stats)
                }
                PerfMetric::History => unreachable!(),
            };

            self.perf_text = Some((title, big_val, max_val, stats));
            self.perf_text_key = Some(text_key);
        }
        let Some((title, big_val, max_val, stats)) = self.perf_text.take() else {
            return;
        };
        let mut series_buf = [0.0; 60];
        let series = match self.active_metric {
            PerfMetric::Cpu => state.cpu_history.copy_values(&mut series_buf),
            PerfMetric::Memory => state.mem_history.copy_values(&mut series_buf),
            PerfMetric::Disk => state.active_disk_history().copy_values(&mut series_buf),
            PerfMetric::Network => state
                .active_net_history()
                .map_or(&[][..], |h| h.rx.copy_values(&mut series_buf)),
            PerfMetric::Npu => state.active_npu_history().copy_values(&mut series_buf),
            _ => state.active_gpu_history().copy_values(&mut series_buf),
        };
        if self.active_metric == PerfMetric::Cpu {
            let s = state.latest.as_ref().map(|x| &x.summary);
            let logical_cpus = s
                .map(|x| x.logical_cpus as usize)
                .filter(|&n| n > 0)
                .unwrap_or_else(|| s.map_or(0, |x| x.per_core_cpu.len()));
            if text_changed {
                self.cpu_labels.0 = if logical_cpus > 0 {
                    format!("逻辑核心 ({logical_cpus})")
                } else {
                    "逻辑核心".to_owned()
                };
            }
            let seg1_w = 58.0;
            let seg2_w = if logical_cpus >= 100 {
                114.0
            } else if logical_cpus > 0 {
                104.0
            } else {
                78.0
            };
            let track_w = seg1_w + seg2_w + 8.0;
            let seg_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
            let track_r = Rect::new((px + pw - track_w).round(), seg_y, track_w, 28.0);

            self.painter.draw_text(
                "CPU",
                Rect::new(px, right_r.y + 20.0, 44.0, 26.0),
                FontStyle::Brand,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                &big_val,
                Rect::new(
                    px + 48.0,
                    right_r.y + 18.0,
                    (pw - track_w - 60.0).max(80.0),
                    28.0,
                ),
                FontStyle::KpiValue,
                TextAlign::Left,
                &t.text_1,
            );
            if text_changed {
                self.cpu_labels.1 = s
                    .map(|x| {
                        if logical_cpus > 0 {
                            format!("{} · {} 逻辑核心", x.cpu_name, logical_cpus)
                        } else {
                            x.cpu_name.clone()
                        }
                    })
                    .unwrap_or_else(|| "正在采集处理器信息...".to_owned());
            }
            self.painter.draw_text(
                &self.cpu_labels.1,
                Rect::new(px, right_r.y + 48.0, (pw - track_w - 16.0).max(120.0), 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );

            let cpu_labels = std::mem::take(&mut self.cpu_labels);
            self.draw_segmented_two(
                track_r,
                seg1_w,
                "总览",
                &cpu_labels.0,
                !self.cpu_grid_mode,
                self.cpu_seg_x,
                UiAction::SetCpuGrid(false),
                UiAction::SetCpuGrid(true),
            );
            self.cpu_labels = cpu_labels;
        } else if self.active_metric == PerfMetric::Memory {
            let btn_w = 84.0;
            let track_w = 96.0;
            let controls_w = track_w + 8.0 + btn_w;
            let ctrl_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
            let track_r = Rect::new((px + pw - controls_w).round(), ctrl_y, track_w, 28.0);
            let clean_r = Rect::new(track_r.x + track_w + 8.0, ctrl_y, btn_w, 28.0);

            self.painter.draw_text(
                &title,
                Rect::new(px, right_r.y + 20.0, 140.0, 24.0),
                FontStyle::Brand,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                &big_val,
                Rect::new(
                    px + 144.0,
                    right_r.y + 18.0,
                    (pw - controls_w - 156.0).max(80.0),
                    28.0,
                ),
                FontStyle::KpiValue,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                "最近 60 秒 · 温和模式仅释放工作集与低优先级备用页",
                Rect::new(
                    px,
                    right_r.y + 48.0,
                    (pw - controls_w - 16.0).max(120.0),
                    16.0,
                ),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );

            self.draw_segmented_two(
                track_r,
                44.0,
                "温和",
                "深度",
                !self.mem_clean_deep,
                self.mem_seg_x,
                UiAction::SetMemoryCleanMode(false),
                UiAction::SetMemoryCleanMode(true),
            );
            self.draw_outline_btn(
                clean_r,
                "清理内存",
                false,
                false,
                UiAction::CleanSystemMemory,
            );
        } else if self.active_metric == PerfMetric::Network {
            let btn_w = 84.0;
            let ctrl_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
            let dns_r = Rect::new((px + pw - btn_w).round(), ctrl_y, btn_w, 28.0);
            self.painter.draw_text(
                &title,
                Rect::new(px, right_r.y + 22.0, (pw - btn_w - 154.0).max(120.0), 22.0),
                FontStyle::Brand,
                TextAlign::Left,
                &t.text_1,
            );
            let net_sub = if state.selected_net_adapter.is_some() {
                "最近 60 秒 · 单网卡视图"
            } else {
                "最近 60 秒 · 全部活动网卡"
            };
            self.painter.draw_text(
                net_sub,
                Rect::new(px, right_r.y + 44.0, (pw - btn_w - 154.0).max(120.0), 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            self.painter.draw_text(
                &big_val,
                Rect::new(dns_r.x - 142.0, ctrl_y, 128.0, 28.0),
                FontStyle::KpiValue,
                TextAlign::Right,
                &t.text_1,
            );
            self.draw_outline_btn(dns_r, "刷新 DNS", false, false, UiAction::FlushDnsCache);
        } else {
            let gpu_count = if self.active_metric == PerfMetric::Gpu {
                state
                    .latest
                    .as_ref()
                    .map(|x| x.summary.gpus.len())
                    .unwrap_or(0)
            } else {
                0
            };
            let disk_count = if self.active_metric == PerfMetric::Disk {
                state
                    .latest
                    .as_ref()
                    .map(|x| x.summary.disks.len())
                    .unwrap_or(0)
            } else {
                0
            };

            if gpu_count > 1 {
                let gpus = &state.latest.as_ref().unwrap().summary.gpus;
                let shown = gpus.len().min(4);
                let seg_w = 56.0;
                let track_w = shown as f32 * seg_w + 4.0;
                let track_r = Rect::new(
                    (px + pw - track_w).round(),
                    (right_r.y + 20.0).round(),
                    track_w,
                    28.0,
                );
                let big_w = 82.0;
                let title_w = (pw - track_w - big_w - 20.0).max(80.0);
                self.painter.draw_text(
                    &title,
                    Rect::new(px, right_r.y + 22.0, title_w, 22.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.painter.draw_text(
                    "最近 60 秒 · 每秒刷新",
                    Rect::new(px, right_r.y + 44.0, title_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    &big_val,
                    Rect::new(track_r.x - big_w - 10.0, right_r.y + 20.0, big_w, 28.0),
                    FontStyle::KpiValue,
                    TextAlign::Right,
                    &t.text_1,
                );
                self.painter.fill_rounded_rect(track_r, 8.0, &t.subtle);
                self.painter
                    .stroke_rounded_rect(track_r, 8.0, 1.0, &t.border);
                let active_luid = state
                    .selected_gpu_luid
                    .or_else(|| gpus.first().map(|g| g.luid));
                for (idx, gpu) in gpus.iter().take(shown).enumerate() {
                    let sr = Rect::new(
                        track_r.x + 2.0 + idx as f32 * seg_w,
                        track_r.y + 2.0,
                        seg_w,
                        track_r.h - 4.0,
                    );
                    let active = Some(gpu.luid) == active_luid;
                    if active {
                        self.painter.fill_rounded_rect(sr, 6.0, &t.panel);
                        self.painter.stroke_rounded_rect(sr, 6.0, 1.0, &t.border);
                    }
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("GPU {idx}")),
                        sr,
                        FontStyle::Small,
                        TextAlign::Center,
                        &if active { t.text_1 } else { t.text_3 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: sr,
                        action: UiAction::SelectGpu(Some(gpu.luid)),
                    });
                }
            } else if disk_count > 1 {
                let disks = &state.latest.as_ref().unwrap().summary.disks;
                let shown = disks.len().min(3);
                let all_w = 64.0;
                let seg_w = 54.0;
                let track_w = all_w + shown as f32 * seg_w + 4.0;
                let track_r = Rect::new(
                    (px + pw - track_w).round(),
                    (right_r.y + 20.0).round(),
                    track_w,
                    28.0,
                );
                let big_w = 96.0;
                let title_w = (pw - track_w - big_w - 20.0).max(80.0);
                self.painter.draw_text(
                    &title,
                    Rect::new(px, right_r.y + 22.0, title_w, 22.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.painter.draw_text(
                    "最近 60 秒 · 每秒刷新",
                    Rect::new(px, right_r.y + 44.0, title_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    &big_val,
                    Rect::new(track_r.x - big_w - 10.0, right_r.y + 20.0, big_w, 28.0),
                    FontStyle::KpiValue,
                    TextAlign::Right,
                    &t.text_1,
                );
                self.painter.fill_rounded_rect(track_r, 8.0, &t.subtle);
                self.painter
                    .stroke_rounded_rect(track_r, 8.0, 1.0, &t.border);
                let all_r = Rect::new(track_r.x + 2.0, track_r.y + 2.0, all_w, track_r.h - 4.0);
                let all_active = state.selected_disk_instance.is_none();
                if all_active {
                    widgets::draw_card_frame(&self.painter, all_r, 6.0, t.panel, t.border);
                }
                self.painter.draw_text(
                    "全部磁盘",
                    all_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &if all_active { t.text_1 } else { t.text_3 },
                );
                self.hit_regions.push(HitRegion {
                    rect: all_r,
                    action: UiAction::SelectDisk(None),
                });
                for (idx, disk) in disks.iter().take(shown).enumerate() {
                    let sr = Rect::new(
                        all_r.x + all_w + idx as f32 * seg_w,
                        track_r.y + 2.0,
                        seg_w,
                        track_r.h - 4.0,
                    );
                    let active =
                        state.selected_disk_instance.as_deref() == Some(disk.instance.as_str());
                    if active {
                        self.painter.fill_rounded_rect(sr, 6.0, &t.panel);
                        self.painter.stroke_rounded_rect(sr, 6.0, 1.0, &t.border);
                    }
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("磁盘 {idx}")),
                        sr,
                        FontStyle::Small,
                        TextAlign::Center,
                        &if active { t.text_1 } else { t.text_3 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: sr,
                        action: UiAction::SelectDisk(Some(idx)),
                    });
                }
            } else {
                self.painter.draw_text(
                    &title,
                    Rect::new(px, right_r.y + 22.0, pw - 150.0, 22.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.painter.draw_text(
                    "最近 60 秒 · 每秒刷新",
                    Rect::new(px, right_r.y + 44.0, pw - 150.0, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    &big_val,
                    Rect::new(px + pw - 134.0, right_r.y + 22.0, 134.0, 28.0),
                    FontStyle::KpiValue,
                    TextAlign::Right,
                    &t.text_1,
                );
            }
        }

        let mut memory_tooltip = None;
        let chart_y = if self.active_metric == PerfMetric::Memory {
            let comp_r = Rect::new(px, right_r.y + 74.0, pw, 40.0);
            self.mem_comp_rect = comp_r;
            widgets::draw_card_frame(&self.painter, comp_r, 9.0, t.panel, t.border);
            let (total_b, used_b, cache_b) = if self.memory_overview.phys_total_bytes > 0 {
                (
                    self.memory_overview.phys_total_bytes,
                    self.memory_overview.phys_used_bytes,
                    self.memory_overview.system_cache_bytes,
                )
            } else if let Some(s) = state.latest.as_ref() {
                (s.summary.memory_total_bytes, s.summary.memory_used_bytes, 0)
            } else {
                (0, 0, 0)
            };
            let compressed_b = state
                .latest
                .as_ref()
                .filter(|s| !s.summary.telemetry_pending)
                .map(|s| s.summary.memory_compressed_bytes);
            let comp =
                compute_memory_composition(total_b, used_b, compressed_b.unwrap_or(0), cache_b);
            self.painter.draw_text(
                "内存组成",
                Rect::new(comp_r.x + 12.0, comp_r.y + 5.0, 72.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_2,
            );
            let base = self.byte_unit.base();
            let gb_unit = self.byte_unit.size_units()[3];
            let gb_div = base * base * base;
            let active_gb = comp.active_used_bytes as f64 / gb_div;
            let comp_gb = comp.compressed_bytes as f64 / gb_div;
            let cache_gb = comp.cache_bytes as f64 / gb_div;
            let avail_gb = comp.avail_bytes as f64 / gb_div;
            let legend = if total_b > 0 {
                if compressed_b.is_some() && comp.cache_bytes > 0 {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!(
                            "使用中 {active_gb:.1}{gb_unit} · 已压缩 {comp_gb:.1}{gb_unit} · 缓存 {cache_gb:.1}{gb_unit} · 可用 {avail_gb:.1}{gb_unit}",
                            active_gb = Fixed::new(active_gb),
                            comp_gb = Fixed::new(comp_gb),
                            cache_gb = Fixed::new(cache_gb),
                            avail_gb = Fixed::new(avail_gb)
                        ),
                    )
                } else if compressed_b.is_some() {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!(
                            "使用中 {active_gb:.1}{gb_unit} · 已压缩 {comp_gb:.1}{gb_unit} · 可用 {avail_gb:.1}{gb_unit}",
                            active_gb = Fixed::new(active_gb),
                            comp_gb = Fixed::new(comp_gb),
                            avail_gb = Fixed::new(avail_gb)
                        ),
                    )
                } else if comp.cache_bytes > 0 {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!(
                            "使用中 {active_gb:.1}{gb_unit} · 缓存 {cache_gb:.1}{gb_unit} · 可用 {avail_gb:.1}{gb_unit}",
                            active_gb = Fixed::new(active_gb),
                            cache_gb = Fixed::new(cache_gb),
                            avail_gb = Fixed::new(avail_gb)
                        ),
                    )
                } else {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!(
                            "使用中 {active_gb:.1}{gb_unit} · 可用 {avail_gb:.1}{gb_unit}",
                            active_gb = Fixed::new(active_gb),
                            avail_gb = Fixed::new(avail_gb)
                        ),
                    )
                }
            } else {
                "—"
            };
            self.painter.draw_text(
                legend,
                Rect::new(
                    comp_r.x + 88.0,
                    comp_r.y + 5.0,
                    (comp_r.w - 100.0).max(40.0),
                    16.0,
                ),
                FontStyle::SmallMono,
                TextAlign::Right,
                &t.text_3,
            );
            let bar_r = Rect::new(
                comp_r.x + 12.0,
                comp_r.y + 26.0,
                (comp_r.w - 24.0).max(12.0),
                6.0,
            );
            self.painter.fill_rounded_rect(bar_r, 3.0, &t.track);
            if total_b > 0 {
                let mem_col = t.metric_color(MetricKind::Memory);
                self.mem_comp_targets = [
                    comp.active_used_ratio,
                    comp.compressed_ratio,
                    comp.cache_ratio,
                ];
                let anim_active = self.anim_mem_comp[0].clamp(0.0, 1.0);
                let anim_comp = self.anim_mem_comp[1].clamp(0.0, 1.0 - anim_active);
                let anim_cache =
                    self.anim_mem_comp[2].clamp(0.0, (1.0 - anim_active - anim_comp).max(0.0));
                let [active_seg, comp_seg, cache_seg] =
                    memory_bar_segments(bar_r, [anim_active, anim_comp, anim_cache]);
                let active_w = active_seg.w;
                if active_w > 0.0 {
                    self.painter.fill_rounded_rect(active_seg, 3.0, &mem_col);
                }
                if comp_seg.w > 0.0 {
                    let comp_bg = D2D1_COLOR_F {
                        r: mem_col.r,
                        g: mem_col.g,
                        b: mem_col.b,
                        a: 0.72,
                    };
                    self.painter.fill_rounded_rect(comp_seg, 2.0, &comp_bg);
                    let _clip = self.painter.push_clip(comp_seg);
                    let stripe_col = D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.55,
                    };
                    let mut sx = comp_seg.x - comp_seg.h;
                    while sx < comp_seg.x + comp_seg.w {
                        self.painter.draw_line(
                            sx,
                            comp_seg.y + comp_seg.h,
                            sx + comp_seg.h,
                            comp_seg.y,
                            1.0,
                            &stripe_col,
                        );
                        sx += 4.0;
                    }
                }
                if cache_seg.w > 0.0 {
                    let cache_col = D2D1_COLOR_F {
                        r: mem_col.r,
                        g: mem_col.g,
                        b: mem_col.b,
                        a: 0.42,
                    };
                    self.painter.fill_rounded_rect(cache_seg, 2.0, &cache_col);
                }
            }
            if total_b > 0
                && !self.any_overlay_open()
                && comp_r.contains(self.hover_pos.0, self.hover_pos.1)
            {
                memory_tooltip = Some((comp_r, comp, compressed_b));
            }
            right_r.y + 124.0
        } else if self.active_metric == PerfMetric::Disk {
            let bar_y = right_r.y + 74.0;
            let seg_w = 72.0;
            let track_r = Rect::new(px, bar_y, seg_w * 2.0 + 4.0, 28.0);
            widgets::draw_card_frame(&self.painter, track_r, 8.0, t.subtle, t.border);
            for (idx, (label, is_smart)) in [("概览", false), ("健康详情", true)].iter().enumerate()
            {
                let sr = Rect::new(
                    track_r.x + 2.0 + idx as f32 * seg_w,
                    track_r.y + 2.0,
                    seg_w,
                    track_r.h - 4.0,
                );
                let active = self.disk_smart_view == *is_smart;
                if active {
                    widgets::draw_card_frame(&self.painter, sr, 6.0, t.panel, t.border);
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
                    action: UiAction::SetDiskViewSmart(*is_smart),
                });
            }
            if self.disk_smart_view {
                let btn_w = 88.0;
                let btn_r = Rect::new(px + pw - btn_w, bar_y, btn_w, 28.0);
                self.draw_outline_btn(
                    btn_r,
                    if self.disk_smart_loading {
                        "读取中..."
                    } else {
                        "重新读取"
                    },
                    false,
                    self.disk_smart_loading,
                    UiAction::RefreshDiskSmart,
                );
                let panel_r = Rect::new(px, right_r.y + 112.0, pw, (right_r.h - 124.0).max(180.0));
                self.draw_disk_smart_panel(panel_r);
                self.perf_text = Some((title, big_val, max_val, stats));
                return;
            }
            right_r.y + 112.0
        } else {
            right_r.y + 78.0
        };

        let gpu_layout = (self.active_metric == PerfMetric::Gpu)
            .then(|| layout_gpu_perf_regions(right_r, px, pw));
        let chart_h = if let Some(gl) = gpu_layout {
            gl.chart_r.h
        } else if self.active_metric == PerfMetric::Memory {
            (right_r.h - 124.0 - 98.0).clamp(160.0, 320.0)
        } else if self.active_metric == PerfMetric::Disk {
            (right_r.h - 112.0 - 96.0).clamp(160.0, 320.0)
        } else if self.active_metric == PerfMetric::Network {
            (right_r.h - 78.0 - 210.0).clamp(110.0, 240.0)
        } else {
            (right_r.h - 78.0 - 96.0).clamp(180.0, 340.0)
        };
        let chart_r = Rect::new(px, chart_y, pw, chart_h);
        widgets::draw_card_frame(&self.painter, chart_r, 12.0, t.panel, t.border);

        if self.active_metric == PerfMetric::Cpu && self.cpu_grid_mode {
            let cores = state
                .latest
                .as_ref()
                .map(|s| s.summary.per_core_cpu.as_slice())
                .unwrap_or(&[]);
            if cores.is_empty() {
                self.painter.draw_text(
                    "等待第二次采样以计算每核占用...",
                    chart_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
            } else {
                let cols = if cores.len() <= 4 {
                    2
                } else if cores.len() <= 16 {
                    4
                } else if cores.len() <= 32 && pw < 720.0 {
                    6
                } else {
                    8
                };
                let rows_cnt = cores.len().div_ceil(cols).max(1);
                let pad = 12.0;
                let gap = 8.0;
                let cell_w =
                    ((chart_r.w - pad * 2.0 - gap * (cols - 1) as f32) / cols as f32).floor();
                let avail_h = chart_r.h - pad * 2.0 - gap * (rows_cnt - 1) as f32;
                let cell_h = (avail_h / rows_cnt as f32).clamp(46.0, 74.0).floor();
                let grid_h = pad * 2.0 + rows_cnt as f32 * cell_h + (rows_cnt - 1) as f32 * gap;
                self.list_scroll.viewport = chart_r;
                self.list_scroll.content_h = grid_h;
                self.clamp_list_scroll(chart_r.h, grid_h);

                let _clip = self.painter.push_clip(chart_r);
                let first =
                    (self.list_scroll.offset / (cell_h + gap)).floor().max(0.0) as usize * cols;
                let count = ((chart_r.h / (cell_h + gap)).ceil() as usize + 2) * cols;
                for (idx, &pct) in cores.iter().enumerate().skip(first).take(count) {
                    let c = idx % cols;
                    let rr = idx / cols;
                    let cr = Rect::new(
                        (chart_r.x + pad + c as f32 * (cell_w + gap)).round(),
                        (chart_r.y + pad + rr as f32 * (cell_h + gap) - self.list_scroll.offset)
                            .round(),
                        cell_w,
                        cell_h,
                    );
                    if cr.y + cr.h < chart_r.y || cr.y > chart_r.y + chart_r.h {
                        continue;
                    }
                    widgets::draw_card_frame(&self.painter, cr, 6.0, t.subtle, t.border);
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("CPU {idx}")),
                        Rect::new(cr.x + 8.0, cr.y + 6.0, (cr.w * 0.54).max(36.0), 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        &t.text_3,
                    );
                    self.painter.draw_text(
                        format_text(
                            &mut self.fmt_buf,
                            format_args!("{pct:.0}%", pct = Fixed::new(pct)),
                        ),
                        Rect::new(
                            cr.x + cr.w * 0.45,
                            cr.y + 6.0,
                            (cr.w * 0.55 - 8.0).max(28.0),
                            16.0,
                        ),
                        FontStyle::SmallMono,
                        TextAlign::Right,
                        &t.text_1,
                    );
                    let bar_w = (cr.w - 16.0).max(8.0);
                    let bar_y = (cr.y + cr.h - 12.0).round();
                    self.painter.fill_rounded_rect(
                        Rect::new(cr.x + 8.0, bar_y, bar_w, 4.0),
                        2.0,
                        &t.track,
                    );
                    let fill_w = (bar_w * (pct / 100.0).clamp(0.0, 1.0)).max(if pct > 0.5 {
                        2.0
                    } else {
                        0.0
                    });
                    if fill_w > 0.0 {
                        self.painter.fill_rounded_rect(
                            Rect::new(cr.x + 8.0, bar_y, fill_w, 4.0),
                            2.0,
                            &t.metric_color(MetricKind::Cpu),
                        );
                    }
                }
            }
        } else {
            let mkind = match self.active_metric {
                PerfMetric::Cpu => MetricKind::Cpu,
                PerfMetric::Memory => MetricKind::Memory,
                PerfMetric::Disk => MetricKind::Disk,
                PerfMetric::Network => MetricKind::Network,
                PerfMetric::Gpu => MetricKind::Gpu,
                PerfMetric::Npu => MetricKind::Npu,
                PerfMetric::History => MetricKind::History,
            };
            let stroke_col = t.metric_color(mkind);
            let mut area_fill = stroke_col;
            area_fill.a = if t.mode == ThemeMode::Dark {
                0.15
            } else {
                0.11
            };
            let is_network = self.active_metric == PerfMetric::Network;
            let legend_h = if is_network { 20.0 } else { 0.0 };
            let plot_r = Rect::new(
                chart_r.x + 12.0,
                chart_r.y + 10.0 + legend_h,
                chart_r.w - 24.0,
                chart_r.h - 20.0 - legend_h,
            );
            self.painter.draw_area_chart(
                0,
                state
                    .view_rev
                    .wrapping_mul(8)
                    .wrapping_add(self.active_metric as u64),
                plot_r,
                series,
                max_val,
                ChartColors {
                    stroke: stroke_col,
                    fill: area_fill,
                    grid: t.border,
                },
            );
            if is_network {
                let mut tx_buf = [0.0; 60];
                let tx = state
                    .active_net_history()
                    .map_or(&[][..], |h| h.tx.copy_values(&mut tx_buf));
                self.painter.draw_area_chart(
                    1,
                    state
                        .view_rev
                        .wrapping_mul(8)
                        .wrapping_add(PerfMetric::Network as u64),
                    plot_r,
                    tx,
                    max_val,
                    ChartColors {
                        stroke: t.text_2,
                        fill: fade_color(t.text_2, 0.0),
                        grid: fade_color(t.border, 0.0),
                    },
                );
                for (index, (label, color)) in [("接收", stroke_col), ("发送", t.text_2)]
                    .into_iter()
                    .enumerate()
                {
                    let x = chart_r.x + 14.0 + index as f32 * 72.0;
                    let y = chart_r.y + 14.0;
                    self.painter
                        .draw_line(x, y + 4.0, x + 16.0, y + 4.0, 1.6, &color);
                    self.painter.draw_text(
                        label,
                        Rect::new(x + 22.0, y - 4.0, 40.0, 16.0),
                        FontStyle::Small,
                        TextAlign::Left,
                        &t.text_2,
                    );
                }
                self.painter.draw_text(
                    format_rate_mbps_into(&mut self.fmt_buf, max_val as f64, self.byte_unit, 2),
                    Rect::new(chart_r.x + chart_r.w - 124.0, chart_r.y + 10.0, 110.0, 16.0),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    &t.text_3,
                );
            } else if let Some(&last_v) = series.last() {
                let mv = max_val.max(1.0);
                let py = plot_r.y + plot_r.h - (last_v.clamp(0.0, mv) / mv) * plot_r.h;
                let px_end = plot_r.x + plot_r.w;
                self.painter
                    .fill_circle(px_end, py, 10.0, &fade_color(stroke_col, 0.22));
                self.painter.fill_circle(px_end, py, 2.8, &stroke_col);
            }
        }

        let stats_y = if let Some(gl) = gpu_layout {
            let active_gpu = state
                .latest
                .as_ref()
                .and_then(|s| state.active_gpu(&s.summary));
            let engines = [
                ("3D", active_gpu.map_or(0.0, |g| g.engine_3d)),
                ("Copy", active_gpu.map_or(0.0, |g| g.engine_copy)),
                (
                    "视频编码",
                    active_gpu.map_or(0.0, |g| g.engine_video_encode),
                ),
                (
                    "视频解码",
                    active_gpu.map_or(0.0, |g| g.engine_video_decode),
                ),
            ];
            let eng_col = t.metric_color(MetricKind::Gpu);
            let ew = ((pw - 30.0) / 4.0).max(40.0);
            for (i, (label, pct)) in engines.iter().enumerate() {
                let er = Rect::new(
                    px + i as f32 * (ew + 10.0),
                    gl.engines_r.y,
                    ew,
                    gl.engines_r.h,
                );
                widgets::draw_card_frame(&self.painter, er, 8.0, t.panel, t.border);
                self.painter.draw_text(
                    label,
                    Rect::new(er.x + 10.0, er.y + 6.0, (er.w * 0.6).max(36.0), 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
                self.painter.draw_text(
                    format_text(
                        &mut self.fmt_buf,
                        format_args!("{pct:.0}%", pct = Fixed::new(*pct)),
                    ),
                    Rect::new(
                        er.x + er.w * 0.5,
                        er.y + 6.0,
                        (er.w * 0.5 - 10.0).max(24.0),
                        14.0,
                    ),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    &t.text_1,
                );
                let bar_r = Rect::new(er.x + 10.0, er.y + er.h - 11.0, (er.w - 20.0).max(8.0), 5.0);
                self.painter.fill_rounded_rect(bar_r, 2.5, &t.track);
                let fill_w = (bar_r.w * (pct / 100.0).clamp(0.0, 1.0)).max(if *pct > 0.5 {
                    2.0
                } else {
                    0.0
                });
                if fill_w > 0.0 {
                    self.painter.fill_rounded_rect(
                        Rect::new(bar_r.x, bar_r.y, fill_w, bar_r.h),
                        2.5,
                        &eng_col,
                    );
                }
            }
            gl.stats_y
        } else {
            chart_r.y + chart_r.h + 14.0
        };
        let stat_h = if self.active_metric == PerfMetric::Memory {
            64.0
        } else {
            58.0
        };
        let sw = ((pw - 30.0) / 4.0).max(40.0);
        for (i, (k, v)) in stats.iter().enumerate() {
            let sx = px + i as f32 * (sw + 10.0);
            let tile = Rect::new(sx, stats_y, sw, stat_h);
            widgets::draw_card_frame(&self.painter, tile, 9.0, t.panel, t.border);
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

        if self.active_metric == PerfMetric::Network {
            let panel_y = stats_y + stat_h + 14.0;
            let panel_h = (right_r.y + right_r.h - panel_y - 12.0).max(96.0);
            #[cfg(test)]
            {
                self.net_stats_bottom_y = stats_y + stat_h;
                self.net_adapter_panel_y = panel_y;
            }
            let panel_r = Rect::new(px, panel_y, pw, panel_h);
            widgets::draw_card_frame(&self.painter, panel_r, 10.0, t.panel, t.border);

            self.painter.draw_text(
                "网络适配器",
                Rect::new(panel_r.x + 14.0, panel_r.y + 10.0, 88.0, 18.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                "点击切换单张网卡或查看全部",
                Rect::new(
                    panel_r.x + 104.0,
                    panel_r.y + 10.0,
                    (panel_r.w - 216.0).max(40.0),
                    18.0,
                ),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            let all_r = Rect::new(panel_r.x + panel_r.w - 98.0, panel_r.y + 8.0, 84.0, 26.0);
            self.draw_outline_btn(
                all_r,
                "全部网卡",
                state.selected_net_adapter.is_none(),
                false,
                UiAction::SelectNetAdapter(None),
            );

            let list_r = Rect::new(
                panel_r.x + 10.0,
                panel_r.y + 40.0,
                (panel_r.w - 20.0).max(120.0),
                (panel_r.h - 48.0).max(40.0),
            );
            let adapters = state
                .latest
                .as_ref()
                .map(|s| s.summary.net_adapters.as_slice())
                .unwrap_or(&[]);
            if adapters.is_empty() {
                self.painter.draw_text(
                    "未检测到活动网络适配器",
                    list_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
            } else {
                let row_h = 30.0;
                let gap = 4.0;
                let content_h = adapters.len() as f32 * (row_h + gap) - gap;
                self.list_scroll.viewport = list_r;
                self.list_scroll.content_h = content_h;
                self.clamp_list_scroll(list_r.h, content_h);
                let _clip = self.painter.push_clip(list_r);
                let overlay_open = self.any_overlay_open();
                for (idx, adapter) in adapters.iter().enumerate() {
                    let ry =
                        (list_r.y + idx as f32 * (row_h + gap) - self.list_scroll.offset).round();
                    let rr = Rect::new(list_r.x, ry, list_r.w, row_h);
                    if rr.y + rr.h < list_r.y || rr.y > list_r.y + list_r.h {
                        continue;
                    }
                    let selected = state.selected_net_adapter == Some(adapter.luid);
                    let hovered = !overlay_open && rr.contains(self.hover_pos.0, self.hover_pos.1);
                    if selected {
                        widgets::draw_card_frame(
                            &self.painter,
                            rr,
                            7.0,
                            t.nav_active,
                            t.border_strong,
                        );
                    } else if hovered {
                        self.painter.fill_rounded_rect(rr, 7.0, &t.hover);
                    } else {
                        self.painter.fill_rounded_rect(rr, 7.0, &t.subtle);
                    }

                    let dot_r = Rect::new(rr.x + 10.0, rr.y + (row_h - 8.0) * 0.5, 8.0, 8.0);
                    if selected {
                        self.painter.fill_rounded_rect(dot_r, 4.0, &t.accent);
                    } else {
                        self.painter
                            .stroke_rounded_rect(dot_r, 4.0, 1.0, &t.border_strong);
                    }

                    let rates_w = 184.0;
                    let link_w = if rr.w > 520.0 { 72.0 } else { 0.0 };
                    let kind_w = 34.0;
                    let badge_w = if adapter.is_default_egress { 64.0 } else { 0.0 };
                    let left_avail =
                        (rr.w - 28.0 - rates_w - link_w - kind_w - badge_w - 16.0).max(40.0);
                    let show_desc = left_avail > 240.0
                        && !adapter.description.is_empty()
                        && adapter.description != adapter.name;
                    let name_w = if show_desc {
                        (left_avail * 0.42).clamp(90.0, 160.0)
                    } else {
                        left_avail
                    };
                    self.painter.draw_text(
                        &adapter.name,
                        Rect::new(rr.x + 26.0, rr.y + 6.0, name_w, 18.0),
                        if selected {
                            FontStyle::BodyMedium
                        } else {
                            FontStyle::Body
                        },
                        TextAlign::Left,
                        &t.text_1,
                    );
                    self.painter.draw_text(
                        if adapter.is_hardware {
                            "物理"
                        } else {
                            "虚拟"
                        },
                        Rect::new(rr.x + 26.0 + name_w + 6.0, rr.y + 7.0, kind_w, 16.0),
                        FontStyle::Small,
                        TextAlign::Left,
                        &t.text_3,
                    );
                    if show_desc {
                        let desc_x = rr.x + 26.0 + name_w + 6.0 + kind_w + 4.0;
                        let desc_w =
                            (rr.w - rates_w - link_w - badge_w - (desc_x - rr.x) - 10.0).max(40.0);
                        self.painter.draw_text(
                            &adapter.description,
                            Rect::new(desc_x, rr.y + 7.0, desc_w, 16.0),
                            FontStyle::Small,
                            TextAlign::Left,
                            &t.text_3,
                        );
                    }
                    if adapter.is_default_egress {
                        let badge = Rect::new(
                            rr.x + rr.w - rates_w - link_w - badge_w - 12.0,
                            rr.y + 6.0,
                            58.0,
                            18.0,
                        );
                        self.painter.fill_rounded_rect(badge, 4.0, &t.track);
                        self.painter.draw_text(
                            "默认出口",
                            badge,
                            FontStyle::Small,
                            TextAlign::Center,
                            &t.text_2,
                        );
                    }
                    if link_w > 0.0 {
                        let link_x = rr.x + rr.w - rates_w - link_w - 12.0;
                        let link_txt =
                            format_link_speed_into(&mut self.fmt_buf, adapter.link_speed_bps);
                        self.painter.draw_text(
                            link_txt,
                            Rect::new(link_x, rr.y + 7.0, link_w, 16.0),
                            FontStyle::SmallMono,
                            TextAlign::Right,
                            &t.text_3,
                        );
                    }
                    let rate_txt = format_net_pair_into(
                        &mut self.fmt_buf,
                        adapter.rx_bytes_per_sec,
                        adapter.tx_bytes_per_sec,
                    );
                    self.painter.draw_text(
                        rate_txt,
                        Rect::new(rr.x + rr.w - rates_w - 10.0, rr.y + 7.0, rates_w, 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Right,
                        &if selected { t.text_1 } else { t.text_2 },
                    );
                    if let Some(rect) = rr.intersect(list_r) {
                        self.hit_regions.push(HitRegion {
                            rect,
                            action: UiAction::SelectNetAdapter(Some(adapter.luid)),
                        });
                    }
                }
            }
        }
        if let Some((comp_r, comp, compressed_b)) = memory_tooltip {
            let tip_w = (comp_r.w).min(360.0);
            let tip_h = 84.0;
            let tip_r = Rect::new(
                (comp_r.x + comp_r.w - tip_w).max(right_r.x + 12.0),
                comp_r.y + comp_r.h + 6.0,
                tip_w,
                tip_h,
            );
            self.painter.draw_shadow_rounded_rect(tip_r, 8.0, 0.9);
            widgets::draw_card_frame(&self.painter, tip_r, 8.0, t.surface, t.border_strong);
            self.fmt_buf.clear();
            self.fmt_buf.push_str(if compressed_b.is_some() {
                "使用中(未压缩): "
            } else {
                "使用中: "
            });
            write_mem_unit(&mut self.fmt_buf, comp.active_used_bytes, self.byte_unit);
            self.painter.draw_text(
                &self.fmt_buf,
                Rect::new(tip_r.x + 12.0, tip_r.y + 8.0, tip_r.w - 24.0, 16.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_1,
            );
            self.fmt_buf.clear();
            self.fmt_buf.push_str("已压缩内存: ");
            if compressed_b.is_some() {
                write_mem_unit(&mut self.fmt_buf, comp.compressed_bytes, self.byte_unit);
            } else {
                self.fmt_buf.push_str("待采样");
            }
            self.fmt_buf.push_str(" · 系统缓存: ");
            write_mem_unit(&mut self.fmt_buf, comp.cache_bytes, self.byte_unit);
            self.fmt_buf.push_str(" · 可用: ");
            write_mem_unit(&mut self.fmt_buf, comp.avail_bytes, self.byte_unit);
            self.painter.draw_text(
                &self.fmt_buf,
                Rect::new(tip_r.x + 12.0, tip_r.y + 28.0, tip_r.w - 24.0, 16.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_2,
            );
            self.painter.draw_text(
                "物理内存 = 使用中（含已压缩）+ 可用；系统缓存与两者重叠，不单独占一段",
                Rect::new(tip_r.x + 12.0, tip_r.y + 52.0, tip_r.w - 24.0, 20.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
        }
        self.perf_text = Some((title, big_val, max_val, stats));
    }

    #[inline(never)]
    fn draw_disk_smart_panel(&mut self, r: Rect) {
        let t = self.theme;
        let summary_h = 92.0;
        let summary_r = Rect::new(r.x, r.y, r.w, summary_h);
        widgets::draw_card_frame(&self.painter, summary_r, 12.0, t.panel, t.border);

        if self.disk_smart_loading && self.disk_smart_health.is_none() {
            self.painter.draw_text(
                "正在按需读取磁盘 S.M.A.R.T. 健康信息...",
                summary_r,
                FontStyle::Body,
                TextAlign::Center,
                &t.text_3,
            );
            return;
        }

        let Some(health) = self.disk_smart_health.as_ref() else {
            self.painter.draw_text(
                "点击「重新读取」获取当前磁盘 S.M.A.R.T. 健康详情（按需单次读取，不唤醒休眠磁盘）",
                summary_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
            return;
        };

        let status_col = match health.status {
            SmartHealthStatus::Healthy => t.metric_color(MetricKind::Disk),
            SmartHealthStatus::Warning => t.amber,
            SmartHealthStatus::Critical => t.danger,
            SmartHealthStatus::ProtectedSkipped
            | SmartHealthStatus::Sleeping
            | SmartHealthStatus::AccessDenied
            | SmartHealthStatus::Unavailable => t.text_3,
        };

        let model_txt = format_text(
            &mut self.fmt_buf,
            format_args!(
                "{} · PhysicalDrive{} · {}",
                health.model,
                health.drive_index,
                health.protocol.label()
            ),
        );
        self.painter.draw_text(
            model_txt,
            Rect::new(
                summary_r.x + 16.0,
                summary_r.y + 14.0,
                (summary_r.w - 200.0).max(120.0),
                20.0,
            ),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );

        let badge_w = 160.0;
        let badge_r = Rect::new(
            summary_r.x + summary_r.w - badge_w - 16.0,
            summary_r.y + 12.0,
            badge_w,
            24.0,
        );
        self.painter
            .fill_rounded_rect(badge_r, 6.0, &fade_color(status_col, 0.14));
        self.painter.draw_text(
            health.status.label(),
            badge_r,
            FontStyle::Small,
            TextAlign::Center,
            &status_col,
        );

        if let Some(life) = health.remaining_life_percent {
            let life_txt = format_text(&mut self.fmt_buf, format_args!("剩余寿命 {life}%"));
            self.painter.draw_text(
                life_txt,
                Rect::new(summary_r.x + 16.0, summary_r.y + 42.0, 120.0, 16.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_2,
            );
            self.painter.draw_text(
                &health.status_detail,
                Rect::new(
                    summary_r.x + 140.0,
                    summary_r.y + 42.0,
                    (summary_r.w - 156.0).max(80.0),
                    16.0,
                ),
                FontStyle::Small,
                TextAlign::Right,
                &t.text_3,
            );
            let bar_r = Rect::new(
                summary_r.x + 16.0,
                summary_r.y + 66.0,
                (summary_r.w - 32.0).max(20.0),
                8.0,
            );
            self.painter.fill_rounded_rect(bar_r, 4.0, &t.track);
            let fill_w = (bar_r.w * (f32::from(life) / 100.0).clamp(0.0, 1.0)).max(2.0);
            self.painter.fill_rounded_rect(
                Rect::new(bar_r.x, bar_r.y, fill_w, bar_r.h),
                4.0,
                &status_col,
            );
        } else {
            self.painter.draw_text(
                &health.status_detail,
                Rect::new(
                    summary_r.x + 16.0,
                    summary_r.y + 48.0,
                    (summary_r.w - 32.0).max(80.0),
                    20.0,
                ),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
        }

        // 3x2 grid of key metric cards.
        let grid_y = summary_r.y + summary_r.h + 12.0;
        let col_gap = 10.0;
        let row_gap = 10.0;
        let card_w = ((r.w - col_gap * 2.0) / 3.0).max(80.0);
        let card_h = 68.0;

        for idx in 0..6 {
            let col = idx % 3;
            let row = idx / 3;
            let cr = Rect::new(
                r.x + col as f32 * (card_w + col_gap),
                grid_y + row as f32 * (card_h + row_gap),
                card_w,
                card_h,
            );
            widgets::draw_card_frame(&self.painter, cr, 9.0, t.panel, t.border);

            let label = match idx {
                0 => "健康状态",
                1 => "当前温度",
                2 => "剩余寿命",
                3 => "通电时间 / 次数",
                4 => "累计读取 / 写入",
                _ => "媒体错误 / 协议",
            };
            self.painter.draw_text(
                label,
                Rect::new(cr.x + 12.0, cr.y + 10.0, cr.w - 24.0, 14.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );

            let val_txt = match idx {
                0 => health.status.label(),
                1 => {
                    if let Some(temp) = health.temperature_celsius {
                        format_text(&mut self.fmt_buf, format_args!("{temp} °C"))
                    } else {
                        "—"
                    }
                }
                2 => {
                    if let Some(life) = health.remaining_life_percent {
                        format_text(&mut self.fmt_buf, format_args!("{life}%"))
                    } else {
                        "—"
                    }
                }
                3 => match (health.power_on_hours, health.power_cycles) {
                    (Some(h), Some(c)) => {
                        format_text(&mut self.fmt_buf, format_args!("{h} 小时 · {c} 次"))
                    }
                    (Some(h), None) => format_text(&mut self.fmt_buf, format_args!("{h} 小时")),
                    (None, Some(c)) => format_text(&mut self.fmt_buf, format_args!("{c} 次")),
                    (None, None) => "—",
                },
                4 => {
                    self.fmt_buf.clear();
                    match (health.data_read_bytes, health.data_written_bytes) {
                        (Some(rb), Some(wb)) => {
                            write_mem_unit(&mut self.fmt_buf, rb, self.byte_unit);
                            self.fmt_buf.push_str(" / ");
                            write_mem_unit(&mut self.fmt_buf, wb, self.byte_unit);
                        }
                        (Some(rb), None) => {
                            self.fmt_buf.push_str("读 ");
                            write_mem_unit(&mut self.fmt_buf, rb, self.byte_unit);
                        }
                        (None, Some(wb)) => {
                            self.fmt_buf.push_str("写 ");
                            write_mem_unit(&mut self.fmt_buf, wb, self.byte_unit);
                        }
                        (None, None) => self.fmt_buf.push('—'),
                    }
                    &self.fmt_buf
                }
                _ => {
                    if let Some(errs) = health.media_errors {
                        format_text(
                            &mut self.fmt_buf,
                            format_args!("{errs} 次 · {}", health.protocol.label()),
                        )
                    } else {
                        health.protocol.label()
                    }
                }
            };
            self.painter.draw_text(
                val_txt,
                Rect::new(cr.x + 12.0, cr.y + 32.0, cr.w - 24.0, 20.0),
                FontStyle::Mono,
                TextAlign::Left,
                &t.text_1,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{compute_memory_composition, memory_bar_segments};
    use crate::painter::Rect;

    #[test]
    fn memory_segments_stay_inside_fractional_and_narrow_bars() {
        for width in [0.0, 0.5, 1.0, 2.0, 3.4, 17.5, 372.25] {
            let bar = Rect::new(20.0, 40.0, width, 6.0);
            for ratios in [
                [0.99, 0.005, 0.005],
                [0.0, 0.5, 0.5],
                [0.33, 0.33, 0.34],
                [1.0, 1.0, 1.0],
            ] {
                let mut right = bar.x;
                for segment in memory_bar_segments(bar, ratios) {
                    assert!(segment.x >= right);
                    assert!(segment.w >= 0.0);
                    assert!(segment.x + segment.w <= bar.x + bar.w + 0.0001);
                    right = segment.x + segment.w;
                }
            }
        }
        let sampled_zero = compute_memory_composition(100, 60, 0, 20);
        assert_eq!(sampled_zero.active_used_bytes, 60);
        assert_eq!(sampled_zero.compressed_ratio, 0.0);
    }

    #[test]
    fn memory_composition_does_not_draw_overlapping_system_cache() {
        let gib = 1024_u64 * 1024 * 1024;
        let layout = compute_memory_composition(16 * gib, 10 * gib, 2 * gib, 4 * gib);
        assert_eq!(layout.active_used_bytes, 8 * gib);
        assert_eq!(layout.compressed_bytes, 2 * gib);
        assert_eq!(layout.cache_bytes, 4 * gib);
        assert_eq!(layout.avail_bytes, 6 * gib);
        assert!((layout.active_used_ratio - 0.5).abs() < 1e-5);
        assert!((layout.compressed_ratio - 0.125).abs() < 1e-5);
        assert_eq!(layout.cache_ratio, 0.0);
        assert_eq!(
            layout.active_used_bytes + layout.compressed_bytes + layout.avail_bytes,
            16 * gib
        );

        let clamped = compute_memory_composition(8 * gib, 3 * gib, 5 * gib, 10 * gib);
        assert_eq!(clamped.active_used_bytes, 0);
        assert_eq!(clamped.compressed_bytes, 3 * gib);
        assert_eq!(clamped.avail_bytes, 5 * gib);
        assert_eq!(clamped.cache_bytes, 8 * gib);

        let zero = compute_memory_composition(0, 100, 50, 20);
        assert_eq!(zero.active_used_ratio, 0.0);
        assert_eq!(zero.compressed_ratio, 0.0);
        assert_eq!(zero.cache_ratio, 0.0);
    }
}
