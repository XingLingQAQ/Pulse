//! Memory cleaner tab.

use crate::painter::{FontStyle, Rect, TextAlign};
use crate::*;
use velt_core::{MemoryCleanTargets, format_unix_local_into, write_freed_bytes};
use velt_state::AppState;

impl VeltUi {
    #[inline(never)]
    pub(crate) fn draw_memory_cleaner_tab(&mut self, r: Rect, _state: &AppState) {
        let t = self.theme;
        let mut text = std::mem::take(&mut self.fmt_buf);
        text.clear();
        if let Some(hotkey) = self.memory_clean_hotkey {
            let _ = write!(text, "快捷键 {hotkey}");
        }
        let body = self.draw_page_header(
            r,
            "内存清理",
            "查看内存分布、选择清理项目并设置自动清理",
            &text,
        );
        self.list_scroll.viewport = body;
        let log_rows = self.mem_clean_logs.len().max(1);
        let log_card_h = (log_rows as f32 * 40.0 + 8.0).max(56.0);
        let total_content_h = 18.0
            + 166.0
            + 20.0
            + 22.0
            + 3.0 * (66.0 + 10.0)
            + 12.0
            + 22.0
            + 116.0
            + 22.0
            + 22.0
            + log_card_h
            + 24.0;
        self.list_scroll.content_h = total_content_h.max(body.h);
        self.clamp_list_scroll(body.h, self.list_scroll.content_h);

        let pw = (body.w - 64.0)
            .clamp(540.0, 820.0)
            .min(body.w - 32.0)
            .max(280.0);
        let px = (body.x + (body.w - pw) * 0.5).floor();
        let mut y = (body.y + 18.0 - self.list_scroll.offset).round();

        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(body);

        let ov = self.memory_overview;
        let phys_pct = if ov.phys_total_bytes > 0 {
            (ov.phys_used_bytes as f32 / ov.phys_total_bytes as f32) * 100.0
        } else {
            0.0
        };
        let commit_pct = if ov.commit_limit_bytes > 0 {
            (ov.commit_total_bytes as f32 / ov.commit_limit_bytes as f32) * 100.0
        } else {
            0.0
        };

        // Top 3-column overview card
        let ov_card_h = 166.0;
        let ov_card = Rect::new(px, y, pw, ov_card_h);
        self.painter.fill_rounded_rect(ov_card, 10.0, &t.panel);
        self.painter
            .stroke_rounded_rect(ov_card, 10.0, 1.0, &t.border);

        let col_w = ((pw - 32.0) / 3.0).max(120.0);
        // Col 1: Physical Memory
        let c1 = Rect::new(px + 16.0, y + 14.0, col_w - 12.0, 92.0);
        self.painter.draw_text(
            "物理内存 (Physical)",
            Rect::new(c1.x, c1.y, c1.w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        self.painter.draw_text(
            format_text(
                &mut text,
                format_args!("{phys_pct:.1}%", phys_pct = Fixed::new(phys_pct)),
            ),
            Rect::new(c1.x, c1.y + 20.0, c1.w, 26.0),
            FontStyle::KpiValue,
            TextAlign::Left,
            &t.text_1,
        );
        self.draw_clean_progress_bar(c1.x, c1.y + 52.0, c1.w, 5.0, phys_pct);
        text.clear();
        text.push_str("已用 ");
        write_freed_bytes(&mut text, ov.phys_used_bytes);
        text.push_str(" / ");
        write_freed_bytes(&mut text, ov.phys_total_bytes);
        text.push_str(" · 可用 ");
        write_freed_bytes(&mut text, ov.phys_avail_bytes);
        self.painter.draw_text(
            &text,
            Rect::new(c1.x, c1.y + 64.0, c1.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            &t.text_2,
        );

        // Col 2: Commit / Page File
        let c2 = Rect::new(px + 16.0 + col_w, y + 14.0, col_w - 12.0, 92.0);
        self.painter.draw_line(
            c2.x - 8.0,
            c2.y + 4.0,
            c2.x - 8.0,
            c2.y + 80.0,
            1.0,
            &t.border,
        );
        self.painter.draw_text(
            "提交内存 (Commit / Page)",
            Rect::new(c2.x, c2.y, c2.w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        self.painter.draw_text(
            format_text(
                &mut text,
                format_args!("{commit_pct:.1}%", commit_pct = Fixed::new(commit_pct)),
            ),
            Rect::new(c2.x, c2.y + 20.0, c2.w, 26.0),
            FontStyle::KpiValue,
            TextAlign::Left,
            &t.text_1,
        );
        self.draw_clean_progress_bar(c2.x, c2.y + 52.0, c2.w, 5.0, commit_pct);
        text.clear();
        text.push_str("已提交 ");
        write_freed_bytes(&mut text, ov.commit_total_bytes);
        text.push_str(" / ");
        write_freed_bytes(&mut text, ov.commit_limit_bytes);
        self.painter.draw_text(
            &text,
            Rect::new(c2.x, c2.y + 64.0, c2.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            &t.text_2,
        );

        // Col 3: System Cache & Kernel Pool
        let c3 = Rect::new(px + 16.0 + col_w * 2.0, y + 14.0, col_w - 12.0, 92.0);
        self.painter.draw_line(
            c3.x - 8.0,
            c3.y + 4.0,
            c3.x - 8.0,
            c3.y + 80.0,
            1.0,
            &t.border,
        );
        self.painter.draw_text(
            "系统缓存与内核池",
            Rect::new(c3.x, c3.y, c3.w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        text.clear();
        text.push_str("文件缓存 ");
        write_freed_bytes(&mut text, ov.system_cache_bytes);
        self.painter.draw_text(
            &text,
            Rect::new(c3.x, c3.y + 24.0, c3.w, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        text.clear();
        text.push_str("分页内核池 ");
        write_freed_bytes(&mut text, ov.kernel_paged_bytes);
        self.painter.draw_text(
            &text,
            Rect::new(c3.x, c3.y + 46.0, c3.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            &t.text_2,
        );
        text.clear();
        text.push_str("非分页池 ");
        write_freed_bytes(&mut text, ov.kernel_nonpaged_bytes);
        self.painter.draw_text(
            &text,
            Rect::new(c3.x, c3.y + 64.0, c3.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            &t.text_2,
        );

        // Overview Card Footer Action Bar (primary action + stats)
        let bar_y = y + 112.0;
        self.painter
            .draw_line(px, bar_y + 0.5, px + pw, bar_y + 0.5, 1.0, &t.border);
        let btn_y = bar_y + 12.0;
        self.draw_primary_btn(
            Rect::new(px + 16.0, btn_y, 112.0, 30.0),
            "立即清理内存",
            UiAction::CleanMemoryCustom,
        );
        let gentle_on = self.mem_targets == MemoryCleanTargets::gentle();
        let deep_on = self.mem_targets == MemoryCleanTargets::deep();
        let ws_only = self.mem_targets
            == MemoryCleanTargets {
                working_sets: true,
                low_priority_standby: false,
                standby_list: false,
                system_file_cache: false,
                modified_page_list: false,
                combine_pages: false,
            };

        text.clear();
        text.push_str("上次释放 ");
        if let Some(bytes) = self.mem_last_freed_bytes {
            write_freed_bytes(&mut text, bytes);
        } else {
            text.push('—');
        }
        text.push_str(" · 会话累计 ");
        write_freed_bytes(&mut text, self.mem_session_freed_bytes);
        self.painter.draw_text(
            &text,
            Rect::new(px + 140.0, btn_y, (pw - 156.0).max(80.0), 30.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            &t.text_2,
        );
        y += ov_card_h + 20.0;

        // 6-item Checkable Clean Region Matrix (2-column grid) + right-aligned presets
        self.painter.draw_text(
            "选择清理项目（自动保存）",
            Rect::new(px, y + 4.0, (pw - 240.0).max(120.0), 18.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        let preset_w = 70.0;
        let preset_x = px + pw - (preset_w * 3.0 + 12.0);
        self.draw_outline_btn(
            Rect::new(preset_x, y, preset_w, 24.0),
            "温和推荐",
            gentle_on,
            false,
            UiAction::ApplyMemPreset(0),
        );
        self.draw_outline_btn(
            Rect::new(preset_x + preset_w + 6.0, y, preset_w, 24.0),
            "深度全清",
            deep_on,
            false,
            UiAction::ApplyMemPreset(1),
        );
        self.draw_outline_btn(
            Rect::new(preset_x + (preset_w + 6.0) * 2.0, y, preset_w, 24.0),
            "仅工作集",
            ws_only,
            false,
            UiAction::ApplyMemPreset(2),
        );
        y += 30.0;

        let targets = [
            (
                0usize,
                "进程工作集 (Working Sets)",
                "收缩进程闲置物理页，立竿见影",
                "安全",
                false,
                self.mem_targets.working_sets,
            ),
            (
                1,
                "低优先级备用列表 (Standby · Low)",
                "释放低优先级系统缓存页，几乎无感",
                "安全",
                false,
                self.mem_targets.low_priority_standby,
            ),
            (
                2,
                "全量备用列表 (Standby · Full)",
                "强力释放全部备用缓存，冷启动略慢",
                "强力",
                true,
                self.mem_targets.standby_list,
            ),
            (
                5,
                "物理页合并去重 (Combine Lists)",
                "合并相同只读物理页降低实际占用",
                "安全",
                false,
                self.mem_targets.combine_pages,
            ),
            (
                3,
                "系统文件缓存 (System File Cache)",
                "清空 Windows 系统文件读写缓存",
                "强力",
                true,
                self.mem_targets.system_file_cache,
            ),
            (
                4,
                "已修改页面落盘 (Modified List)",
                "将未落盘脏页写入页面文件后释放",
                "强力",
                true,
                self.mem_targets.modified_page_list,
            ),
        ];

        let cell_gap = 10.0;
        let cell_w = ((pw - cell_gap) * 0.5).max(160.0);
        let cell_h = 66.0;
        for (i, (idx, name, desc, tag, is_power, checked)) in targets.into_iter().enumerate() {
            let col = i % 2;
            let row = i / 2;
            let cx = px + col as f32 * (cell_w + cell_gap);
            let cy = y + row as f32 * (cell_h + cell_gap);
            let cr = Rect::new(cx, cy, cell_w, cell_h);
            let hovered =
                !self.any_overlay_open() && cr.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter
                .fill_rounded_rect(cr, 9.0, &if hovered { t.hover } else { t.panel });
            self.painter.stroke_rounded_rect(
                cr,
                9.0,
                1.0,
                &if checked { t.accent } else { t.border },
            );

            let box_r = Rect::new(cr.x + 14.0, cr.y + 14.0, 16.0, 16.0);
            if checked {
                self.painter.fill_rounded_rect(box_r, 4.0, &t.accent);
                self.painter.draw_text(
                    "✓",
                    box_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.accent_inv,
                );
            } else {
                self.painter.fill_rounded_rect(box_r, 4.0, &t.subtle);
                self.painter
                    .stroke_rounded_rect(box_r, 4.0, 1.0, &t.border_strong);
            }

            let tag_r = Rect::new(cr.x + cr.w - 50.0, cr.y + 12.0, 36.0, 18.0);
            self.painter.fill_rounded_rect(
                tag_r,
                4.0,
                &if is_power {
                    fade_color(t.amber, 0.16)
                } else {
                    t.subtle
                },
            );
            self.painter.draw_text(
                tag,
                tag_r,
                FontStyle::Small,
                TextAlign::Center,
                &if is_power { t.amber } else { t.text_2 },
            );

            self.painter.draw_text(
                name,
                Rect::new(cr.x + 38.0, cr.y + 12.0, (cr.w - 94.0).max(40.0), 20.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                desc,
                Rect::new(cr.x + 38.0, cr.y + 36.0, (cr.w - 52.0).max(40.0), 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );

            self.hit_regions.push(HitRegion {
                rect: cr,
                action: UiAction::ToggleMemTarget(idx),
            });
        }
        y += 3.0 * (cell_h + cell_gap) + 12.0;

        // Auto-Clean Policy Card
        self.painter.draw_text(
            "自动清理",
            Rect::new(px, y, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        y += 22.0;

        let policy_h = 116.0;
        let policy_card = Rect::new(px, y, pw, policy_h);
        self.painter.fill_rounded_rect(policy_card, 10.0, &t.panel);
        self.painter
            .stroke_rounded_rect(policy_card, 10.0, 1.0, &t.border);

        // Row 1: Threshold
        self.painter.draw_text(
            "物理内存超阈值自动清理",
            Rect::new(px + 16.0, y + 10.0, pw - 310.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        self.painter.draw_text(
            "达到设定占用后自动清理，至少间隔 5 分钟",
            Rect::new(px + 16.0, y + 30.0, pw - 310.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        let thresh_opts: [(Option<u8>, &str); 5] = [
            (None, "关闭"),
            (Some(75), "75%"),
            (Some(80), "80%"),
            (Some(85), "85%"),
            (Some(90), "90%"),
        ];
        let tb_w = 48.0;
        let tb_gap = 6.0;
        let mut tbx = px + pw - 16.0 - (5.0 * tb_w + 4.0 * tb_gap);
        for (val, lbl) in thresh_opts {
            self.draw_outline_btn(
                Rect::new(tbx, y + 15.0, tb_w, 28.0),
                lbl,
                self.auto_clean_mem_threshold == val,
                false,
                UiAction::SetAutoCleanThreshold(val),
            );
            tbx += tb_w + tb_gap;
        }
        self.painter
            .draw_line(px, y + 58.5, px + pw, y + 58.5, 1.0, &t.border);

        // Row 2: Interval
        self.painter.draw_text(
            "定时周期自动清理",
            Rect::new(px + 16.0, y + 68.0, pw - 290.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        self.painter.draw_text(
            "按固定周期在后台自动按当前勾选区域清理内存",
            Rect::new(px + 16.0, y + 88.0, pw - 290.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        let int_opts: [(Option<u16>, &str); 4] = [
            (None, "关闭"),
            (Some(15), "15 分钟"),
            (Some(30), "30 分钟"),
            (Some(60), "60 分钟"),
        ];
        let ib_w = 60.0;
        let mut ibx = px + pw - 16.0 - (4.0 * ib_w + 3.0 * tb_gap);
        for (val, lbl) in int_opts {
            self.draw_outline_btn(
                Rect::new(ibx, y + 73.0, ib_w, 28.0),
                lbl,
                self.auto_clean_interval_mins == val,
                false,
                UiAction::SetAutoCleanInterval(val),
            );
            ibx += ib_w + tb_gap;
        }
        y += policy_h + 22.0;

        // Clean Logs Card
        self.painter.draw_text(
            "最近清理记录",
            Rect::new(px, y, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        y += 22.0;

        let log_rows = self.mem_clean_logs.len().max(1);
        let log_card_h = (log_rows as f32 * 40.0 + 8.0).max(56.0);
        let log_card = Rect::new(px, y, pw, log_card_h);
        self.painter.fill_rounded_rect(log_card, 10.0, &t.panel);
        self.painter
            .stroke_rounded_rect(log_card, 10.0, 1.0, &t.border);

        if self.mem_clean_logs.is_empty() {
            self.painter.draw_text(
                "暂无清理记录 · 点击上方「立即清理内存」开始首次记录",
                log_card,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
        } else {
            for (idx, entry) in self.mem_clean_logs.iter().enumerate() {
                let ry = y + 4.0 + idx as f32 * 40.0;
                if idx > 0 {
                    self.painter.draw_line(
                        px + 16.0,
                        ry + 0.5,
                        px + pw - 16.0,
                        ry + 0.5,
                        1.0,
                        &t.border,
                    );
                }
                let time_str = format_unix_local_into(&mut text, entry.timestamp_unix);
                let short_time = time_str.split_whitespace().last().unwrap_or(time_str);
                self.painter.draw_text(
                    short_time,
                    Rect::new(px + 16.0, ry, 76.0, 40.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    &t.text_3,
                );
                let trig_r = Rect::new(px + 96.0, ry + 10.0, 44.0, 20.0);
                self.painter.fill_rounded_rect(trig_r, 5.0, &t.accent_soft);
                self.painter.draw_text(
                    entry.trigger,
                    trig_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_1,
                );
                format_text(
                    &mut text,
                    format_args!("{}% → {}% · ", entry.before_pct, entry.after_pct),
                );
                if entry.freed_bytes > 0 {
                    text.push_str("释放 ");
                    write_freed_bytes(&mut text, entry.freed_bytes);
                } else {
                    text.push_str("已整理");
                }
                self.painter.draw_text(
                    &text,
                    Rect::new(px + 150.0, ry, pw - 166.0, 40.0),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    &t.text_1,
                );
            }
        }
        self.fmt_buf = text;

        drop(_clip);
        self.clip_regions_since(hit_start, dbl_start, rclick_start, body);
    }

    pub(crate) fn draw_clean_progress_bar(&self, x: f32, y: f32, w: f32, h: f32, pct: f32) {
        let t = self.theme;
        self.painter
            .fill_rounded_rect(Rect::new(x, y, w, h), h * 0.5, &t.track);
        let fill_w = (w * (pct.clamp(0.0, 100.0) / 100.0)).max(if pct > 0.0 { 3.0 } else { 0.0 });
        if fill_w > 0.0 {
            let color = if pct > 90.0 {
                t.danger
            } else if pct > 75.0 {
                t.amber
            } else {
                t.accent
            };
            self.painter
                .fill_rounded_rect(Rect::new(x, y, fill_w, h), h * 0.5, &color);
        }
    }
}
