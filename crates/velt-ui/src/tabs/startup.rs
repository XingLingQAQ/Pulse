//! Startup items tab.

use std::fmt::Write;
use std::sync::Arc;

use crate::components::table;
use crate::painter::{FontStyle, Rect, TextAlign};
use crate::*;
use velt_core::StartupSource;

impl VeltUi {
    #[inline(never)]
    pub(crate) fn draw_startup_tab(&mut self, r: Rect) {
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let t = self.theme;
        let enabled_cnt = self.startup_enabled;
        let startups = std::mem::take(&mut self.startups);
        let exes = std::mem::take(&mut self.startup_exes);
        let body = self.draw_page_header(
            r,
            "启动应用",
            "统一管理注册表 Run 与启动目录（非破坏性开关）",
            "",
        );
        let summary_txt = format_text(
            &mut label_buf,
            format_args!("{enabled_cnt} / {} 已启用", startups.len()),
        );
        self.draw_page_header_actions(
            r.x + r.w - 22.0,
            r.y + 13.0,
            28.0,
            Some((
                summary_txt,
                FontStyle::SmallMono,
                r.x + r.w - 126.0 - 96.0 - 132.0,
                r.y + 18.0,
                20.0,
            )),
            &[("+ 添加启动项", 104.0), ("导出 CSV…", 88.0)],
            &mut |i| {
                if i == 0 {
                    UiAction::AddStartupItem
                } else {
                    UiAction::ExportCsv(ActiveTab::Startup)
                }
            },
        );

        let hdr = Rect::new(
            body.x + 20.0,
            body.y + 4.0,
            (body.w - 40.0).max(40.0),
            COLHDR_H - 4.0,
        );
        let name_w = self.col_w(3, 0, 200.0);
        let src_w = self.col_w(3, 1, 104.0);
        let state_w = 64.0;
        let cmd_w = (hdr.w - name_w - src_w - state_w).max(80.0);

        self.painter.draw_text(
            "应用",
            Rect::new(hdr.x + 12.0, hdr.y, (name_w - 12.0).max(20.0), hdr.h),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        let c0 = ColSide {
            col_idx: 0,
            default_w: 200.0,
            min_w: 120.0,
            max_w: 720.0,
        };
        let c1 = ColSide {
            col_idx: 1,
            default_w: 104.0,
            min_w: 56.0,
            max_w: 320.0,
        };
        self.push_col_divider(hdr.x + name_w, hdr, 3, Some(c0), None);
        self.painter.draw_text(
            "命令行 / 路径",
            Rect::new(
                hdr.x + name_w + 12.0,
                hdr.y,
                (cmd_w - 12.0).max(20.0),
                hdr.h,
            ),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        self.push_col_divider(hdr.x + name_w + cmd_w, hdr, 3, None, Some(c1));
        self.painter.draw_text(
            "来源",
            Rect::new(hdr.x + name_w + cmd_w, hdr.y, src_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );
        self.draw_static_col_divider(hdr.x + name_w + cmd_w + src_w, hdr);
        self.painter.draw_text(
            "状态",
            Rect::new(hdr.x + name_w + cmd_w + src_w, hdr.y, state_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );

        let vis = self.begin_virtual_table(body, body.y + COLHDR_H, startups.len());
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(self.list_scroll.viewport);

        for (idx, item) in startups
            .iter()
            .enumerate()
            .take((vis.first + vis.count).min(startups.len()))
            .skip(vis.first)
        {
            let Some(rr) = vis.row_rect(body, idx) else {
                continue;
            };
            let hovered = !self.run_modal_open
                && !self.context_menu.open
                && rr.contains(self.hover_pos.0, self.hover_pos.1);
            table::draw_row_shell(
                &self.painter,
                &t,
                rr,
                self.is_context_startup(&item.id),
                hovered,
            );
            let exe = exes.get(idx).map_or("", String::as_str);
            self.draw_process_icon(exe, Rect::new(rr.x + 10.0, rr.y + 9.0, 18.0, 18.0));
            self.painter.draw_text(
                &item.name,
                Rect::new(rr.x + 36.0, rr.y, name_w - 40.0, rr.h),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                &item.command,
                Rect::new(
                    rr.x + 10.0 + name_w + 12.0,
                    rr.y,
                    (cmd_w - 20.0).max(20.0),
                    rr.h,
                ),
                FontStyle::SmallMono,
                TextAlign::Left,
                &t.text_3,
            );
            let src_label = match item.source {
                StartupSource::RegistryCurrentUser => "HKCU\\Run",
                StartupSource::RegistryLocalMachine => "HKLM\\Run",
                StartupSource::StartupFolder => "启动目录",
            };
            self.painter.draw_text(
                src_label,
                Rect::new(rr.x + 10.0 + name_w + cmd_w, rr.y, src_w, rr.h),
                FontStyle::SmallMono,
                TextAlign::Center,
                &t.text_3,
            );
            let state_x = rr.x + 10.0 + name_w + cmd_w + src_w;
            let sw_r = Rect::new(
                (state_x + (state_w - 32.0) * 0.5).round(),
                rr.y + 9.0,
                32.0,
                18.0,
            );
            let id_key = self
                .startup_id_keys
                .get(idx)
                .cloned()
                .unwrap_or_else(|| Arc::from(item.id.as_str()));
            self.draw_pill_switch(
                sw_r,
                item.enabled,
                UiAction::ToggleStartup(Arc::clone(&id_key)),
            );
            let title_start = self.context_titles.len();
            let _ = write!(self.context_titles, "{}", item.name);
            self.rclick_regions.push(RClickRegion {
                rect: rr,
                title: title_start..self.context_titles.len(),
                target: ContextTarget::Startup {
                    id: id_key,
                    enabled: item.enabled,
                    has_cmd: !item.command.is_empty(),
                    can_delete: !velt_core::is_protected_startup_item(item),
                },
            });
        }
        self.startups = startups;
        self.startup_exes = exes;
        self.label_buf = label_buf;
        drop(_clip);
        self.clip_regions_since(
            hit_start,
            dbl_start,
            rclick_start,
            self.list_scroll.viewport,
        );
    }
}
