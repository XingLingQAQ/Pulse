//! Windows services tab.

use std::fmt::Write;
use std::sync::Arc;

use crate::painter::{FontStyle, Rect, TextAlign};
use crate::*;
use velt_core::{ServiceStartType, ServiceStatus};
use velt_state::AppState;

impl VeltUi {
    #[inline(never)]
    pub(crate) fn draw_services_tab(&mut self, r: Rect, state: &AppState) {
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let t = self.theme;
        if !self.svc_cache_key.as_ref().is_some_and(|k| {
            (k.0, k.1.as_str()) == (self.services.len(), state.search_query.as_str())
        }) {
            let skey = (self.services.len(), state.search_query.clone());
            let q = state.search_query.to_lowercase();
            self.cached_svc_indices = self
                .services
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    q.is_empty()
                        || s.name.to_lowercase().contains(&q)
                        || s.display_name.to_lowercase().contains(&q)
                        || s.description.to_lowercase().contains(&q)
                        || s.pid.is_some_and(|p| p.to_string().contains(&q))
                })
                .map(|(i, _)| i)
                .collect();
            self.cached_svc_running = self
                .cached_svc_indices
                .iter()
                .filter(|&&i| self.services[i].status == ServiceStatus::Running)
                .count();
            self.svc_cache_key = Some(skey);
        }
        let matching_indices = std::mem::take(&mut self.cached_svc_indices);

        let running = self.cached_svc_running;
        let body = self.draw_page_header(r, "Windows 服务", "查看与控制本机系统服务（SCM）", "");
        let export_btn = Rect::new(r.x + r.w - 110.0, r.y + 13.0, 88.0, 28.0);
        self.painter.draw_text(
            format_text(
                &mut label_buf,
                format_args!("{running} / {} 运行中", matching_indices.len()),
            ),
            Rect::new(export_btn.x - 132.0, r.y + 18.0, 120.0, 20.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            &t.text_3,
        );
        self.draw_outline_btn(
            export_btn,
            "导出 CSV…",
            false,
            false,
            UiAction::ExportCsv(ActiveTab::Services),
        );

        let hdr = Rect::new(
            body.x + 20.0,
            body.y + 4.0,
            (body.w - 40.0).max(40.0),
            COLHDR_H - 4.0,
        );
        let name_w = self.col_w(2, 0, 170.0);
        let pid_w = self.col_w(2, 1, 66.0);
        let (st_w, type_w, act_w) = (82.0, 82.0, 110.0);
        let desc_w = (hdr.w - name_w - pid_w - st_w - type_w - act_w).max(80.0);

        self.painter.draw_text(
            "名称",
            Rect::new(hdr.x + 12.0, hdr.y, (name_w - 12.0).max(20.0), hdr.h),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        let c0 = ColSide {
            col_idx: 0,
            default_w: 170.0,
            min_w: 120.0,
            max_w: 720.0,
        };
        let c1 = ColSide {
            col_idx: 1,
            default_w: 66.0,
            min_w: 56.0,
            max_w: 320.0,
        };
        let mut cx = hdr.x + name_w;
        self.push_col_divider(cx, hdr, 2, Some(c0), Some(c1));
        self.painter.draw_text(
            "PID",
            Rect::new(cx, hdr.y, pid_w, hdr.h),
            FontStyle::SmallMono,
            TextAlign::Center,
            &t.text_3,
        );
        cx += pid_w;
        self.push_col_divider(cx, hdr, 2, Some(c1), None);
        self.painter.draw_text(
            "描述",
            Rect::new(cx + 12.0, hdr.y, (desc_w - 12.0).max(20.0), hdr.h),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        cx += desc_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "状态",
            Rect::new(cx, hdr.y, st_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );
        cx += st_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "启动类型",
            Rect::new(cx, hdr.y, type_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );
        cx += type_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "操作",
            Rect::new(cx, hdr.y, act_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );

        let list_y = body.y + COLHDR_H;
        self.list_scroll.viewport = Rect::new(body.x, list_y, body.w, (body.h - COLHDR_H).max(1.0));
        let stride = self.row_height() + 1.0;
        self.list_scroll.content_h = matching_indices.len() as f32 * stride + 8.0;
        self.clamp_list_scroll(self.list_scroll.viewport.h, self.list_scroll.content_h);
        let first_idx = (self.list_scroll.offset / stride).floor().max(0.0) as usize;
        let visible_cnt = ((self.list_scroll.viewport.h / stride).ceil() as usize) + 2;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(self.list_scroll.viewport);

        for (disp_i, &svc_idx) in matching_indices
            .iter()
            .enumerate()
            .skip(first_idx)
            .take(visible_cnt)
        {
            let s = &self.services[svc_idx];
            let ry = (list_y + 2.0 + disp_i as f32 * stride - self.list_scroll.offset).round();
            if ry + self.row_height() < list_y || ry > body.y + body.h {
                continue;
            }
            let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());
            let ctx_selected = self.is_context_service(&s.name);
            if ctx_selected {
                self.painter.fill_rounded_rect(rr, 8.0, &t.selected);
                self.draw_row_accent(rr);
            } else if !self.run_modal_open
                && !self.context_menu.open
                && rr.contains(self.hover_pos.0, self.hover_pos.1)
            {
                self.painter.fill_rounded_rect(rr, 8.0, &t.hover);
            }

            let mut vx = rr.x + 10.0;
            self.painter.draw_text(
                &s.name,
                Rect::new(vx + 12.0, rr.y, (name_w - 18.0).max(20.0), rr.h),
                FontStyle::Mono,
                TextAlign::Left,
                &t.text_1,
            );
            vx += name_w;
            let pid_str = if let Some(pid) = s.pid {
                format_text(&mut label_buf, format_args!("{pid}"))
            } else {
                "—"
            };
            self.painter.draw_text(
                pid_str,
                Rect::new(vx, rr.y, pid_w, rr.h),
                FontStyle::Mono,
                TextAlign::Center,
                &t.text_3,
            );
            vx += pid_w;
            let desc = if !s.display_name.is_empty() {
                &s.display_name
            } else {
                &s.description
            };
            self.painter.draw_text(
                desc,
                Rect::new(vx + 12.0, rr.y, desc_w - 20.0, rr.h),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_2,
            );
            vx += desc_w;

            let st_txt = match s.status {
                ServiceStatus::Running => "正在运行",
                ServiceStatus::Stopped => "已停止",
                ServiceStatus::Paused => "已暂停",
                ServiceStatus::StartPending => "正在启动",
                ServiceStatus::StopPending => "正在停止",
                ServiceStatus::Other(_) => "其他",
            };
            let badge_w = 60.0;
            let badge_x = (vx + (st_w - badge_w) * 0.5).round();
            self.draw_mini_badge(Rect::new(badge_x, rr.y + 8.0, badge_w, 20.0), st_txt);
            vx += st_w;

            let type_txt = match s.start_type {
                ServiceStartType::Auto => "自动",
                ServiceStartType::AutoDelayed => "自动(延迟)",
                ServiceStartType::Manual => "手动",
                ServiceStartType::Disabled => "已禁用",
                ServiceStartType::Boot => "引导",
                ServiceStartType::System => "系统",
                ServiceStartType::Unknown => "未知",
            };
            self.painter.draw_text(
                type_txt,
                Rect::new(vx, rr.y, type_w, rr.h),
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
            vx += type_w;

            let act_start = (vx + (act_w - 74.0) * 0.5).round();
            let toggle_r = Rect::new(act_start, rr.y, 34.0, rr.h);
            let restart_r = Rect::new(act_start + 40.0, rr.y, 34.0, rr.h);
            let is_running = s.status == ServiceStatus::Running;
            self.painter.draw_text(
                if is_running { "停止" } else { "启动" },
                toggle_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_2,
            );
            self.painter.draw_text(
                "重启",
                restart_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_2,
            );
            let name_key = self
                .service_name_keys
                .get(svc_idx)
                .cloned()
                .unwrap_or_else(|| Arc::from(s.name.as_str()));
            self.hit_regions.push(HitRegion {
                rect: toggle_r,
                action: UiAction::ToggleService(Arc::clone(&name_key)),
            });
            self.hit_regions.push(HitRegion {
                rect: restart_r,
                action: UiAction::RestartService(Arc::clone(&name_key)),
            });
            let title_start = self.context_titles.len();
            let _ = write!(self.context_titles, "{}", s.name);
            self.rclick_regions.push(RClickRegion {
                rect: rr,
                title: title_start..self.context_titles.len(),
                target: ContextTarget::Service {
                    name: name_key,
                    running: is_running,
                },
            });
        }
        drop(_clip);
        self.clip_regions_since(
            hit_start,
            dbl_start,
            rclick_start,
            self.list_scroll.viewport,
        );
        self.cached_svc_indices = matching_indices;
        self.label_buf = label_buf;
    }
}
