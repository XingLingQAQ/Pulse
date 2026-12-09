//! User sessions tab.

use std::fmt::Write;

use crate::painter::{FontStyle, Rect, TextAlign};
use crate::*;
use velt_core::SessionState;
use velt_state::AppState;

impl VeltUi {
    #[inline(never)]
    pub(crate) fn draw_users_tab(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        if !self.user_cache_key.as_ref().is_some_and(|k| {
            (k.0, k.1, k.2.as_str())
                == (
                    state.view_rev,
                    self.sessions.len(),
                    state.search_query.as_str(),
                )
        }) {
            let ukey = (
                state.view_rev,
                self.sessions.len(),
                state.search_query.clone(),
            );
            self.cached_users = state.aggregate_user_sessions(&self.sessions);
            self.user_cache_key = Some(ukey);
        }
        let rows = std::mem::take(&mut self.cached_users);
        let body = self.draw_page_header(
            r,
            "用户与会话",
            "管理本机与 RDP 远程桌面会话的资源占用",
            "WTS API",
        );

        let hdr = Rect::new(body.x + 20.0, body.y + 4.0, body.w - 40.0, COLHDR_H - 4.0);
        let (sess_w, st_w, cpu_w, mem_w, act_w) = (100.0, 86.0, 76.0, 96.0, 104.0);
        let user_w = (hdr.w - sess_w - st_w - cpu_w - mem_w - act_w).max(140.0);

        self.painter.draw_text(
            "用户",
            Rect::new(hdr.x + 12.0, hdr.y, (user_w - 12.0).max(20.0), hdr.h),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        let mut cx = hdr.x + user_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "会话",
            Rect::new(cx, hdr.y, sess_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );
        cx += sess_w;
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
            "CPU",
            Rect::new(cx, hdr.y, cpu_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );
        cx += cpu_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "内存",
            Rect::new(cx, hdr.y, mem_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            &t.text_3,
        );
        cx += mem_w;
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
        self.list_scroll.content_h = rows.len() as f32 * stride + 8.0;
        self.clamp_list_scroll(self.list_scroll.viewport.h, self.list_scroll.content_h);
        let first_idx = (self.list_scroll.offset / stride).floor().max(0.0) as usize;
        let visible_cnt = ((self.list_scroll.viewport.h / stride).ceil() as usize) + 2;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(self.list_scroll.viewport);

        for (idx, u) in rows.iter().enumerate().skip(first_idx).take(visible_cnt) {
            let ry = (list_y + 2.0 + idx as f32 * stride - self.list_scroll.offset).round();
            if ry + self.row_height() < list_y || ry > body.y + body.h {
                continue;
            }
            let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());
            let ctx_selected = self.is_context_session(u.session_id);
            if ctx_selected {
                self.painter.fill_rounded_rect(rr, 8.0, &t.selected);
                self.draw_row_accent(rr);
            } else if !self.run_modal_open
                && !self.context_menu.open
                && rr.contains(self.hover_pos.0, self.hover_pos.1)
            {
                self.painter.fill_rounded_rect(rr, 8.0, &t.hover);
            }
            self.draw_process_icon("", Rect::new(rr.x + 10.0, rr.y + 9.0, 18.0, 18.0));
            let uname = if u.domain.is_empty() {
                format_text(
                    &mut self.fmt_buf,
                    format_args!("{}  ({})", u.username, u.process_count),
                )
            } else {
                format_text(
                    &mut self.fmt_buf,
                    format_args!("{}\\{}  ({})", u.domain, u.username, u.process_count),
                )
            };
            self.painter.draw_text(
                uname,
                Rect::new(rr.x + 36.0, rr.y, user_w - 40.0, rr.h),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            let mut vx = rr.x + 10.0 + user_w;
            let sname = if u.session_name.is_empty() {
                format_text(&mut self.fmt_buf, format_args!("S{}", u.session_id))
            } else {
                u.session_name.as_str()
            };
            self.painter.draw_text(
                sname,
                Rect::new(vx, rr.y, sess_w, rr.h),
                FontStyle::SmallMono,
                TextAlign::Center,
                &t.text_3,
            );
            vx += sess_w;
            let st_label = match u.state {
                SessionState::Active => "活跃",
                SessionState::Connected => "已连接",
                SessionState::Disconnected => "已断开",
                SessionState::Idle => "空闲",
                SessionState::Listen => "监听",
                SessionState::Other(_) => "其他",
            };
            let badge_w = 52.0;
            let badge_x = (vx + (st_w - badge_w) * 0.5).round();
            self.draw_mini_badge(Rect::new(badge_x, rr.y + 8.0, badge_w, 20.0), st_label);
            vx += st_w;
            self.painter.draw_text(
                format_text(
                    &mut self.fmt_buf,
                    format_args!("{:.1}%", Fixed::new(u.cpu_percent)),
                ),
                Rect::new(vx, rr.y, cpu_w, rr.h),
                FontStyle::Mono,
                TextAlign::Center,
                &t.text_2,
            );
            vx += cpu_w;
            self.painter.draw_text(
                format_mem_unit_into(&mut self.fmt_buf, u.memory_bytes, self.byte_unit),
                Rect::new(vx, rr.y, mem_w, rr.h),
                FontStyle::Mono,
                TextAlign::Center,
                &t.text_2,
            );
            vx += mem_w;

            let act_start = (vx + (act_w - 74.0) * 0.5).round();
            let disc_r = Rect::new(act_start, rr.y, 34.0, rr.h);
            let logoff_r = Rect::new(act_start + 40.0, rr.y, 34.0, rr.h);
            self.painter.draw_text(
                "断开",
                disc_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.text_2,
            );
            self.painter.draw_text(
                "注销",
                logoff_r,
                FontStyle::Small,
                TextAlign::Center,
                &t.danger,
            );
            self.hit_regions.push(HitRegion {
                rect: disc_r,
                action: UiAction::DisconnectSession(u.session_id),
            });
            self.hit_regions.push(HitRegion {
                rect: logoff_r,
                action: UiAction::RequestLogoffSession(u.session_id),
            });
            let title_start = self.context_titles.len();
            let _ = write!(self.context_titles, "{} · S{}", u.username, u.session_id);
            self.rclick_regions.push(RClickRegion {
                rect: rr,
                title: title_start..self.context_titles.len(),
                target: ContextTarget::UserSession {
                    session_id: u.session_id,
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
        self.cached_users = rows;
    }
}
