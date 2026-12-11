//! User sessions tab with expandable per-session process breakdown.

use std::fmt::Write;

use crate::components::table::{self, InlineAction, StaticCol};
use crate::components::widgets;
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
            if self.expanded_sessions.is_empty()
                && let Some(first) = self
                    .cached_users
                    .iter()
                    .find(|u| u.state == SessionState::Active)
                    .or_else(|| self.cached_users.first())
            {
                self.expanded_sessions.insert(first.session_id);
            }
            self.user_cache_key = Some(ukey);
            self.users_flat_key = None;
        }
        if !self.users_flat_key.as_ref().is_some_and(|k| {
            (k.0, k.1, k.2, k.3.as_str())
                == (
                    state.view_rev,
                    self.sessions.len(),
                    self.users_expanded_rev,
                    state.search_query.as_str(),
                )
        }) {
            let mut flat = Vec::new();
            for (idx, u) in self.cached_users.iter().enumerate() {
                let expanded = self.expanded_sessions.contains(&u.session_id);
                flat.push(UserFlatEntry::Session {
                    idx,
                    expanded,
                    badge_num: idx + 1,
                });
                if expanded && let Some(snap) = state.latest.as_ref() {
                    let mut children: Vec<(u32, &str, f32, u64)> = snap
                        .processes
                        .iter()
                        .filter(|p| p.session_id == u.session_id)
                        .map(|p| (p.pid, p.name.as_str(), p.cpu_percent, p.private_working_set))
                        .collect();
                    children.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0)));
                    for (pid, name, cpu_percent, memory_bytes) in children.into_iter().take(6) {
                        flat.push(UserFlatEntry::Process {
                            pid,
                            name: name.to_owned(),
                            cpu_percent,
                            memory_bytes,
                        });
                    }
                }
            }
            self.users_flat_rows = flat;
            self.users_flat_key = Some((
                state.view_rev,
                self.sessions.len(),
                self.users_expanded_rev,
                state.search_query.clone(),
            ));
        }

        let rows = std::mem::take(&mut self.cached_users);
        let flat = std::mem::take(&mut self.users_flat_rows);
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let right_meta = format_text(
            &mut label_buf,
            format_args!("WTS API · {} 个会话", rows.len()),
        );
        let body = self.draw_page_header(
            r,
            "用户与会话",
            "管理本机 Console 与 RDP 远程桌面会话的资源占用",
            right_meta,
        );

        let hdr = Rect::new(body.x + 20.0, body.y + 4.0, body.w - 40.0, COLHDR_H - 4.0);
        let (sess_w, st_w, cpu_w, mem_w, act_w) = (108.0, 94.0, 82.0, 102.0, 104.0);
        let user_w = (hdr.w - sess_w - st_w - cpu_w - mem_w - act_w).max(140.0);

        table::draw_static_headers(
            &self.painter,
            &t,
            hdr,
            &[
                StaticCol {
                    label: "用户",
                    width: user_w,
                    align: TextAlign::Left,
                    mono: false,
                },
                StaticCol {
                    label: "会话",
                    width: sess_w,
                    align: TextAlign::Center,
                    mono: false,
                },
                StaticCol {
                    label: "状态",
                    width: st_w,
                    align: TextAlign::Center,
                    mono: false,
                },
                StaticCol {
                    label: "CPU",
                    width: cpu_w,
                    align: TextAlign::Right,
                    mono: false,
                },
                StaticCol {
                    label: "内存",
                    width: mem_w,
                    align: TextAlign::Right,
                    mono: false,
                },
                StaticCol {
                    label: "操作",
                    width: act_w,
                    align: TextAlign::Center,
                    mono: false,
                },
            ],
        );

        let vis = self.begin_virtual_table(body, body.y + COLHDR_H, flat.len());
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(self.list_scroll.viewport);

        for (disp_i, entry) in flat.iter().enumerate().skip(vis.first).take(vis.count) {
            let Some(rr) = vis.row_rect(body, disp_i) else {
                continue;
            };
            let hovered = !self.run_modal_open
                && !self.context_menu.open
                && rr.contains(self.hover_pos.0, self.hover_pos.1);

            match entry {
                UserFlatEntry::Session {
                    idx,
                    expanded,
                    badge_num,
                } => {
                    let Some(u) = rows.get(*idx) else {
                        continue;
                    };
                    table::draw_row_shell(
                        &self.painter,
                        &t,
                        rr,
                        self.is_context_session(u.session_id),
                        hovered,
                    );
                    let chev_r = Rect::new(rr.x + 8.0, rr.y + (rr.h - 16.0) * 0.5, 16.0, 16.0);
                    widgets::draw_chevron(&self.painter, chev_r, *expanded, t.text_3);
                    self.hit_regions.push(HitRegion {
                        rect: Rect::new(rr.x + 4.0, rr.y, user_w, rr.h),
                        action: UiAction::ToggleExpandSession(u.session_id),
                    });

                    let badge_r = Rect::new(rr.x + 28.0, rr.y + (rr.h - 22.0) * 0.5, 22.0, 22.0);
                    widgets::draw_card_frame(&self.painter, badge_r, 5.0, t.subtle, t.border);
                    let badge_lbl = format_text(&mut self.fmt_buf, format_args!("U{badge_num}"));
                    self.painter.draw_text(
                        badge_lbl,
                        badge_r,
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        &t.text_1,
                    );

                    let uname_x = badge_r.x + badge_r.w + 8.0;
                    let uname_avail = (rr.x + 10.0 + user_w - uname_x - 8.0).max(40.0);
                    let uname = if u.domain.is_empty() {
                        u.username.as_str()
                    } else {
                        format_text(
                            &mut self.fmt_buf,
                            format_args!("{}\\{}", u.domain, u.username),
                        )
                    };
                    let uname_w = self
                        .painter
                        .measure_text_width(uname, FontStyle::BodyMedium)
                        .min(uname_avail);
                    self.painter.draw_text(
                        uname,
                        Rect::new(uname_x, rr.y, uname_w + 4.0, rr.h),
                        FontStyle::BodyMedium,
                        TextAlign::Left,
                        &t.text_1,
                    );
                    let cnt_x = uname_x + uname_w + 8.0;
                    let cnt_w = (rr.x + 10.0 + user_w - cnt_x - 4.0).max(0.0);
                    if cnt_w >= 40.0 {
                        let cnt_str =
                            format_text(&mut label_buf, format_args!("({} 进程)", u.process_count));
                        self.painter.draw_text(
                            cnt_str,
                            Rect::new(cnt_x, rr.y, cnt_w, rr.h),
                            FontStyle::Small,
                            TextAlign::Left,
                            &t.text_3,
                        );
                    }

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
                        &t.text_2,
                    );
                    vx += sess_w;

                    let (st_label, st_col) = match u.state {
                        SessionState::Active => ("活跃", t.success),
                        SessionState::Connected => ("已连接", t.text_2),
                        SessionState::Disconnected => ("已断开", t.text_3),
                        SessionState::Idle => ("空闲", t.text_3),
                        SessionState::Listen => ("监听", t.text_3),
                        SessionState::Other(_) => ("其他", t.text_3),
                    };
                    self.painter.draw_text(
                        st_label,
                        Rect::new(vx, rr.y, st_w, rr.h),
                        FontStyle::Small,
                        TextAlign::Center,
                        &st_col,
                    );
                    vx += st_w;

                    self.painter.draw_text(
                        format_text(
                            &mut self.fmt_buf,
                            format_args!("{:.1}%", Fixed::new(u.cpu_percent)),
                        ),
                        Rect::new(vx, rr.y, (cpu_w - 8.0).max(20.0), rr.h),
                        FontStyle::Mono,
                        TextAlign::Right,
                        &t.text_1,
                    );
                    vx += cpu_w;

                    self.painter.draw_text(
                        format_mem_unit_into(&mut self.fmt_buf, u.memory_bytes, self.byte_unit),
                        Rect::new(vx, rr.y, (mem_w - 8.0).max(20.0), rr.h),
                        FontStyle::Mono,
                        TextAlign::Right,
                        &t.text_1,
                    );
                    vx += mem_w;

                    const ACTIONS: [InlineAction<'static>; 2] = [
                        InlineAction {
                            label: "断开",
                            width: 34.0,
                            danger: false,
                            enabled: true,
                        },
                        InlineAction {
                            label: "注销",
                            width: 34.0,
                            danger: true,
                            enabled: true,
                        },
                    ];
                    let session_id = u.session_id;
                    table::draw_inline_actions(
                        &self.painter,
                        &t,
                        &mut self.hit_regions,
                        vx,
                        act_w,
                        rr,
                        6.0,
                        &ACTIONS,
                        &mut |i| {
                            Some(if i == 0 {
                                UiAction::DisconnectSession(session_id)
                            } else {
                                UiAction::RequestLogoffSession(session_id)
                            })
                        },
                    );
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
                UserFlatEntry::Process {
                    pid,
                    name,
                    cpu_percent,
                    memory_bytes,
                } => {
                    if hovered {
                        self.painter.fill_rounded_rect(rr, 6.0, &t.hover);
                    }
                    self.painter.draw_text(
                        "└",
                        Rect::new(rr.x + 34.0, rr.y, 16.0, rr.h),
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        &t.text_3,
                    );
                    self.painter.draw_text(
                        name,
                        Rect::new(rr.x + 52.0, rr.y, (user_w - 50.0).max(40.0), rr.h),
                        FontStyle::Body,
                        TextAlign::Left,
                        &t.text_1,
                    );
                    let vx = rr.x + 10.0 + user_w + sess_w;
                    let pid_str = format_text(&mut self.fmt_buf, format_args!("PID {pid}"));
                    self.painter.draw_text(
                        pid_str,
                        Rect::new(vx, rr.y, st_w, rr.h),
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        &t.text_3,
                    );
                    let cpu_x = vx + st_w;
                    self.painter.draw_text(
                        format_text(
                            &mut self.fmt_buf,
                            format_args!("{:.1}%", Fixed::new(*cpu_percent)),
                        ),
                        Rect::new(cpu_x, rr.y, (cpu_w - 8.0).max(20.0), rr.h),
                        FontStyle::Mono,
                        TextAlign::Right,
                        &t.text_2,
                    );
                    let mem_x = cpu_x + cpu_w;
                    self.painter.draw_text(
                        format_mem_unit_into(&mut self.fmt_buf, *memory_bytes, self.byte_unit),
                        Rect::new(mem_x, rr.y, (mem_w - 8.0).max(20.0), rr.h),
                        FontStyle::Mono,
                        TextAlign::Right,
                        &t.text_2,
                    );
                }
            }
        }
        drop(_clip);
        self.clip_regions_since(
            hit_start,
            dbl_start,
            rclick_start,
            self.list_scroll.viewport,
        );
        self.cached_users = rows;
        self.users_flat_rows = flat;
        self.label_buf = label_buf;
    }
}
