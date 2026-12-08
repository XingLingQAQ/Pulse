//! File lock & listening port hunter tab.

use std::fmt::Write;
use std::sync::Arc;

use crate::painter::{FontStyle, Rect, TextAlign};
use crate::*;
use velt_core::PortProtocol;
use velt_state::{AppState, PortDisplayItem, PortProtoFilter, PortStateFilter};

impl VeltUi {
    pub fn hunter_filtered_ports<'a>(&self, state: &'a AppState) -> Vec<&'a ListeningPort> {
        let Some(snap) = &state.latest else {
            return Vec::new();
        };
        self.hunter_filtered_port_indices(state)
            .into_iter()
            .map(|i| &snap.ports[i])
            .collect()
    }

    pub(crate) fn hunter_filtered_port_indices(&self, state: &AppState) -> Vec<usize> {
        let Some(snap) = &state.latest else {
            return Vec::new();
        };
        let raw = self.hunter_port_input.trim().to_lowercase();
        snap.ports
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                if raw.is_empty() {
                    return true;
                }
                if let Some(rest) = raw.strip_prefix(':') {
                    return rest.is_empty()
                        || match rest.parse::<u16>() {
                            Ok(port) => p.local_port == port,
                            Err(_) => p.local_port.to_string().starts_with(rest),
                        };
                }
                let proto = match p.protocol {
                    PortProtocol::Tcp => "tcp",
                    PortProtocol::Udp => "udp",
                };
                p.local_port.to_string().contains(&raw)
                    || proto.contains(&raw)
                    || p.process_name.to_lowercase().contains(&raw)
                    || p.local_addr.to_lowercase().contains(&raw)
                    || p.pid.to_string().contains(&raw)
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub(crate) fn ensure_port_display_cache(&mut self, state: &AppState) {
        if self.port_display_cache_key.as_ref().is_some_and(|k| {
            (k.0, k.1.as_str(), k.2, k.3, k.4)
                == (
                    state.view_rev,
                    self.hunter_port_input.as_str(),
                    self.port_proto_filter,
                    self.port_state_filter,
                    self.port_group_by_app,
                )
        }) {
            return;
        }
        let pkey = (
            state.view_rev,
            self.hunter_port_input.clone(),
            self.port_proto_filter,
            self.port_state_filter,
            self.port_group_by_app,
        );
        let (items, matched_count) = if let Some(snap) = &state.latest {
            velt_state::build_port_display_items(
                &snap.ports,
                &self.hunter_port_input,
                self.port_proto_filter,
                self.port_state_filter,
                self.port_group_by_app,
                &self.expanded_port_groups,
            )
        } else {
            (Vec::new(), 0)
        };
        self.port_group_keys.clear();
        for item in &items {
            if let PortDisplayItem::GroupHeader { process_name, .. } = item {
                self.port_group_keys
                    .push(Arc::from(process_name.to_lowercase().as_str()));
            }
        }
        self.cached_port_items = items;
        self.cached_port_matched_count = matched_count;
        self.port_display_cache_key = Some(pkey);
    }

    pub(crate) fn draw_hunter_tab(&mut self, r: Rect, state: &AppState) {
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let t = self.theme;
        if self.hunter_mode == HunterMode::Port {
            self.ensure_port_display_cache(state);
        }
        let filtered_ports = if self.hunter_mode == HunterMode::Port {
            if !self.port_cache_key.as_ref().is_some_and(|k| {
                (k.0, k.1.as_str()) == (state.view_rev, self.hunter_port_input.as_str())
            }) {
                let pkey = (state.view_rev, self.hunter_port_input.clone());
                self.cached_ports = self.hunter_filtered_port_indices(state);
                self.port_cache_key = Some(pkey);
            }
            std::mem::take(&mut self.cached_ports)
        } else {
            Vec::new()
        };
        let summary = match self.hunter_mode {
            HunterMode::File => {
                if self.hunter_queried_path.is_some() {
                    format_text(
                        &mut label_buf,
                        format_args!("{} 个占用进程", self.hunter_lockers.len()),
                    )
                } else {
                    "Restart Manager API"
                }
            }
            HunterMode::Port => format_text(
                &mut label_buf,
                format_args!("{} 个监听端点", self.cached_port_matched_count),
            ),
        };
        let body = self.draw_page_header(
            r,
            "占用与端口",
            "快速排查文件/目录锁定进程，以及本机 TCP/UDP 监听端口",
            summary,
        );

        let px = body.x + 20.0;
        let pw = (body.w - 40.0).max(200.0);
        let card_h = if self.hunter_mode == HunterMode::Port {
            158.0
        } else {
            126.0
        };
        let card_r = Rect::new(px, body.y + 8.0, pw, card_h);
        self.painter.fill_rounded_rect(card_r, 10.0, t.panel);
        self.painter
            .stroke_rounded_rect(card_r, 10.0, 1.0, t.border);

        // Top-left segmented switch: 文件占用 | 端口与网络
        let seg_r = Rect::new(
            (card_r.x + 14.0).round(),
            (card_r.y + 12.0).round(),
            176.0,
            28.0,
        );
        self.draw_segmented_two(
            seg_r,
            82.0,
            "文件占用",
            "端口与网络",
            self.hunter_mode == HunterMode::File,
            self.hunter_seg_x,
            UiAction::SetHunterMode(HunterMode::File),
            UiAction::SetHunterMode(HunterMode::Port),
        );

        if self.hunter_mode == HunterMode::File {
            let folder_r = Rect::new(
                (card_r.x + card_r.w - 14.0 - 88.0).round(),
                (card_r.y + 13.0).round(),
                88.0,
                26.0,
            );
            let files_r = Rect::new((folder_r.x - 8.0 - 76.0).round(), folder_r.y, 76.0, 26.0);
            self.draw_outline_btn(files_r, "选择文件", false, false, UiAction::PickHunterFiles);
            self.draw_outline_btn(
                folder_r,
                "选择文件夹",
                false,
                false,
                UiAction::PickHunterFolder,
            );
            let hint_w = (files_r.x - (seg_r.x + seg_r.w + 20.0)).max(0.0);
            if hint_w > 120.0 {
                self.painter.draw_text(
                    "支持多文件/目录或拖入",
                    Rect::new(seg_r.x + seg_r.w + 10.0, seg_r.y, hint_w, 28.0),
                    FontStyle::Small,
                    TextAlign::Right,
                    t.text_3,
                );
            }
        } else {
            let export_r = Rect::new(
                (card_r.x + card_r.w - 14.0 - 88.0).round(),
                (card_r.y + 13.0).round(),
                88.0,
                26.0,
            );
            self.draw_outline_btn(
                export_r,
                "导出 CSV…",
                false,
                false,
                UiAction::ExportCsv(ActiveTab::Hunter),
            );
            let hint_w = (export_r.x - (seg_r.x + seg_r.w + 20.0)).max(0.0);
            if hint_w > 120.0 {
                self.painter.draw_text(
                    "支持 :8080 / 8080 / 协议关键字实时过滤",
                    Rect::new(seg_r.x + seg_r.w + 10.0, seg_r.y, hint_w, 28.0),
                    FontStyle::Small,
                    TextAlign::Right,
                    t.text_3,
                );
            }
        }

        let row_y = (card_r.y + 48.0).round();
        let primary_w = 88.0;
        let primary_r = Rect::new(
            (card_r.x + card_r.w - 14.0 - primary_w).round(),
            row_y,
            primary_w,
            32.0,
        );
        let inp_w = (primary_r.x - 8.0 - (card_r.x + 14.0)).max(100.0);
        let inp_r = Rect::new((card_r.x + 14.0).round(), row_y, inp_w, 32.0);

        match self.hunter_mode {
            HunterMode::File => {
                let has_inp = !self.hunter_file_input.is_empty();
                self.painter.fill_rounded_rect(inp_r, 7.0, t.subtle);
                let focused = self.is_input_focused(FocusedInput::HunterFile);
                self.painter.stroke_rounded_rect(
                    inp_r,
                    7.0,
                    1.0,
                    if focused { t.accent } else { t.border },
                );
                let text_pad = if has_inp { 32.0 } else { 10.0 };
                self.draw_text_with_caret(
                    &self.hunter_file_input,
                    "输入或粘贴文件 / 目录路径，例如 D:\\logs\\app.log",
                    Rect::new(
                        inp_r.x + 10.0,
                        inp_r.y,
                        (inp_r.w - 10.0 - text_pad).max(20.0),
                        inp_r.h,
                    ),
                    FontStyle::SmallMono,
                    focused,
                    1.0,
                );
                let focus_w = if has_inp {
                    (inp_r.w - 28.0).max(20.0)
                } else {
                    inp_r.w
                };
                self.hit_regions.push(HitRegion {
                    rect: Rect::new(inp_r.x, inp_r.y, focus_w, inp_r.h),
                    action: UiAction::FocusHunterInput,
                });
                self.text_input_rects.push(inp_r);
                if has_inp {
                    let clr_r = Rect::new(inp_r.x + inp_r.w - 24.0, inp_r.y + 7.0, 18.0, 18.0);
                    self.painter.fill_rounded_rect(clr_r, 9.0, t.track);
                    self.painter.draw_text(
                        "×",
                        clr_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_2,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: clr_r,
                        action: UiAction::ClearHunterFile,
                    });
                }

                self.draw_primary_btn(primary_r, "检查占用", UiAction::RunHunterFileCheck);

                let drop_r = Rect::new(
                    (card_r.x + 14.0).round(),
                    (card_r.y + 88.0).round(),
                    (pw - 28.0).max(80.0),
                    26.0,
                );
                self.painter
                    .draw_dashed_rect(drop_r, 5.0, 4.0, 1.0, t.border_strong);
                let drop_txt = self
                    .hunter_selected_summary
                    .as_deref()
                    .unwrap_or("支持拖入多个文件或文件夹到窗口任意位置，自动回填并立即检查占用");
                self.painter.draw_text(
                    drop_txt,
                    drop_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    if self.hunter_selected_summary.is_some() {
                        t.text_2
                    } else {
                        t.text_3
                    },
                );
            }
            HunterMode::Port => {
                let has_inp = !self.hunter_port_input.is_empty();
                self.painter.fill_rounded_rect(inp_r, 7.0, t.subtle);
                let focused = self.is_input_focused(FocusedInput::HunterPort);
                self.painter.stroke_rounded_rect(
                    inp_r,
                    7.0,
                    1.0,
                    if focused { t.accent } else { t.border },
                );
                let text_pad = if has_inp { 32.0 } else { 10.0 };
                self.draw_text_with_caret(
                    &self.hunter_port_input,
                    "输入端口号 (如 8080 / :8080) 或协议关键字 (TCP / UDP)",
                    Rect::new(
                        inp_r.x + 10.0,
                        inp_r.y,
                        (inp_r.w - 10.0 - text_pad).max(20.0),
                        inp_r.h,
                    ),
                    FontStyle::SmallMono,
                    focused,
                    1.0,
                );
                let focus_w = if has_inp {
                    (inp_r.w - 28.0).max(20.0)
                } else {
                    inp_r.w
                };
                self.hit_regions.push(HitRegion {
                    rect: Rect::new(inp_r.x, inp_r.y, focus_w, inp_r.h),
                    action: UiAction::FocusHunterInput,
                });
                self.text_input_rects.push(inp_r);
                if has_inp {
                    let clr_r = Rect::new(inp_r.x + inp_r.w - 24.0, inp_r.y + 7.0, 18.0, 18.0);
                    self.painter.fill_rounded_rect(clr_r, 9.0, t.track);
                    self.painter.draw_text(
                        "×",
                        clr_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_2,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: clr_r,
                        action: UiAction::ClearHunterPort,
                    });
                }

                self.draw_primary_btn(primary_r, "查询端口", UiAction::RunHunterPortQuery);

                // Quick dev port pills row
                let pill_y = (card_r.y + 88.0).round();
                self.painter.draw_text(
                    "常用端口",
                    Rect::new(card_r.x + 14.0, pill_y, 56.0, 24.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let quick_ports: [u16; 7] = [80, 443, 3000, 5173, 8080, 5432, 6379];
                let active_port_num = self
                    .hunter_port_input
                    .trim()
                    .trim_start_matches(':')
                    .parse::<u16>()
                    .ok();
                let dns_r = Rect::new(card_r.x + card_r.w - 98.0, pill_y - 2.0, 84.0, 28.0);
                let mut qx = (card_r.x + 74.0).round();
                for port in quick_ports {
                    let pr = Rect::new(qx, pill_y, 54.0, 24.0);
                    if pr.x + pr.w > dns_r.x - 10.0 {
                        break;
                    }
                    let active = active_port_num == Some(port);
                    let hovered = !self.run_modal_open
                        && !self.context_menu.open
                        && pr.contains(self.hover_pos.0, self.hover_pos.1);
                    if active {
                        self.painter.fill_rounded_rect(pr, 12.0, t.ink);
                    } else {
                        self.painter.fill_rounded_rect(
                            pr,
                            12.0,
                            if hovered { t.hover } else { t.subtle },
                        );
                        self.painter.stroke_rounded_rect(pr, 12.0, 1.0, t.border);
                    }
                    self.painter.draw_text(
                        format_text(&mut label_buf, format_args!(":{port}")),
                        pr,
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        if active { t.ink_inv } else { t.text_2 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: pr,
                        action: UiAction::SelectQuickPort(port),
                    });
                    qx += 60.0;
                }
                self.draw_outline_btn(dns_r, "刷新 DNS", false, false, UiAction::FlushDnsCache);

                // Filter bar row: protocol pills + state pills + group by app toggle
                let filter_y = (card_r.y + 122.0).round();
                let group_btn_w = 96.0;
                let group_r = Rect::new(
                    (card_r.x + card_r.w - 14.0 - group_btn_w).round(),
                    filter_y,
                    group_btn_w,
                    24.0,
                );
                self.draw_outline_btn(
                    group_r,
                    "按应用分组",
                    self.port_group_by_app,
                    false,
                    UiAction::TogglePortGroupByApp,
                );

                let mut fx = (card_r.x + 14.0).round();
                for (pf, lbl, pw_pill) in [
                    (PortProtoFilter::All, "全部协议", 64.0),
                    (PortProtoFilter::Tcp, "TCP", 44.0),
                    (PortProtoFilter::TcpV6, "TCPv6", 56.0),
                    (PortProtoFilter::Udp, "UDP", 44.0),
                    (PortProtoFilter::UdpV6, "UDPv6", 56.0),
                ] {
                    let pr = Rect::new(fx, filter_y, pw_pill, 24.0);
                    if pr.x + pr.w > group_r.x - 8.0 {
                        break;
                    }
                    let active = self.port_proto_filter == pf;
                    let hovered =
                        !self.any_overlay_open() && pr.contains(self.hover_pos.0, self.hover_pos.1);
                    if active {
                        self.painter.fill_rounded_rect(pr, 12.0, t.ink);
                    } else {
                        self.painter.fill_rounded_rect(
                            pr,
                            12.0,
                            if hovered { t.hover } else { t.subtle },
                        );
                        self.painter.stroke_rounded_rect(pr, 12.0, 1.0, t.border);
                    }
                    self.painter.draw_text(
                        lbl,
                        pr,
                        FontStyle::Small,
                        TextAlign::Center,
                        if active { t.ink_inv } else { t.text_2 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: pr,
                        action: UiAction::SetPortProtoFilter(pf),
                    });
                    fx += pw_pill + 6.0;
                }

                fx += 6.0;
                for (sf, lbl, sw_pill) in [
                    (PortStateFilter::All, "全部状态", 64.0),
                    (PortStateFilter::Listening, "LISTENING", 76.0),
                    (PortStateFilter::Bound, "BOUND", 58.0),
                ] {
                    let sr = Rect::new(fx, filter_y, sw_pill, 24.0);
                    if sr.x + sr.w > group_r.x - 8.0 {
                        break;
                    }
                    let active = self.port_state_filter == sf;
                    let hovered =
                        !self.any_overlay_open() && sr.contains(self.hover_pos.0, self.hover_pos.1);
                    if active {
                        self.painter.fill_rounded_rect(sr, 12.0, t.accent);
                    } else {
                        self.painter.fill_rounded_rect(
                            sr,
                            12.0,
                            if hovered { t.hover } else { t.subtle },
                        );
                        self.painter.stroke_rounded_rect(sr, 12.0, 1.0, t.border);
                    }
                    self.painter.draw_text(
                        lbl,
                        sr,
                        FontStyle::Small,
                        TextAlign::Center,
                        if active { t.accent_inv } else { t.text_2 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: sr,
                        action: UiAction::SetPortStateFilter(sf),
                    });
                    fx += sw_pill + 6.0;
                }
            }
        }

        let table_top = card_r.y + card_r.h + 10.0;
        let hdr = Rect::new(px, table_top + 4.0, pw, COLHDR_H - 4.0);
        let list_y = table_top + COLHDR_H;
        let list_h = (body.y + body.h - list_y).max(1.0);
        self.list_scroll.viewport = Rect::new(body.x, list_y, body.w, list_h);

        match self.hunter_mode {
            HunterMode::File => {
                let (pid_w, type_w, act_w) = (70.0, 120.0, 132.0);
                let proc_w = ((hdr.w - pid_w - type_w - act_w) * 0.36).clamp(130.0, 240.0);
                let path_w = (hdr.w - proc_w - pid_w - type_w - act_w).max(100.0);

                self.painter.draw_text(
                    "进程",
                    Rect::new(hdr.x + 12.0, hdr.y, (proc_w - 12.0).max(20.0), hdr.h),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let mut cx = hdr.x + proc_w;
                self.draw_static_col_divider(cx, hdr);
                self.painter.draw_text(
                    "PID",
                    Rect::new(cx, hdr.y, pid_w, hdr.h),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    t.text_3,
                );
                cx += pid_w;
                self.draw_static_col_divider(cx, hdr);
                self.painter.draw_text(
                    "类型 / 状态",
                    Rect::new(cx, hdr.y, type_w, hdr.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
                cx += type_w;
                self.draw_static_col_divider(cx, hdr);
                self.painter.draw_text(
                    "完整路径",
                    Rect::new(cx + 12.0, hdr.y, (path_w - 12.0).max(20.0), hdr.h),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                cx += path_w;
                self.draw_static_col_divider(cx, hdr);
                self.painter.draw_text(
                    "操作",
                    Rect::new(cx, hdr.y, act_w, hdr.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );

                if let Some(err) = &self.hunter_error {
                    self.painter.draw_text(
                        format_text(&mut label_buf, format_args!("查询失败: {err}")),
                        self.list_scroll.viewport,
                        FontStyle::Body,
                        TextAlign::Center,
                        t.danger,
                    );
                    self.label_buf = label_buf;
                    return;
                }
                if self.hunter_queried_path.is_none() {
                    self.painter.draw_text(
                        "输入路径、拖入文件或使用 Ctrl+K lock <path> 开始检查",
                        self.list_scroll.viewport,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_3,
                    );
                    self.label_buf = label_buf;
                    return;
                }
                if self.hunter_lockers.is_empty() {
                    let cy = self.list_scroll.viewport.y + self.list_scroll.viewport.h * 0.36;
                    self.painter.draw_text(
                        "当前无进程占用该文件",
                        Rect::new(
                            self.list_scroll.viewport.x,
                            cy,
                            self.list_scroll.viewport.w,
                            24.0,
                        ),
                        FontStyle::BodyMedium,
                        TextAlign::Center,
                        t.text_1,
                    );
                    if let Some(q) = &self.hunter_queried_path {
                        self.painter.draw_text(
                            q,
                            Rect::new(
                                self.list_scroll.viewport.x + 24.0,
                                cy + 26.0,
                                self.list_scroll.viewport.w - 48.0,
                                20.0,
                            ),
                            FontStyle::SmallMono,
                            TextAlign::Center,
                            t.text_3,
                        );
                    }
                    self.label_buf = label_buf;
                    return;
                }

                let stride = self.row_height() + 1.0;
                self.list_scroll.content_h = self.hunter_lockers.len() as f32 * stride + 8.0;
                self.clamp_list_scroll(self.list_scroll.viewport.h, self.list_scroll.content_h);
                let first_idx = (self.list_scroll.offset / stride).floor().max(0.0) as usize;
                let visible_cnt = ((self.list_scroll.viewport.h / stride).ceil() as usize) + 2;
                let hit_start = self.hit_regions.len();
                let dbl_start = self.dbl_regions.len();
                let rclick_start = self.rclick_regions.len();
                let _clip = self.painter.push_clip(self.list_scroll.viewport);
                let lockers = std::mem::take(&mut self.hunter_lockers);

                for (idx, row) in lockers.iter().enumerate().skip(first_idx).take(visible_cnt) {
                    let ry = (list_y + 2.0 + idx as f32 * stride - self.list_scroll.offset).round();
                    if ry + self.row_height() < list_y || ry > body.y + body.h {
                        continue;
                    }
                    let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());
                    let ctx_selected = self.is_context_pid(row.pid);
                    if ctx_selected {
                        self.painter.fill_rounded_rect(rr, 8.0, t.selected);
                        self.draw_row_accent(rr);
                    } else if !self.run_modal_open
                        && !self.context_menu.open
                        && rr.contains(self.hover_pos.0, self.hover_pos.1)
                    {
                        self.painter.fill_rounded_rect(rr, 8.0, t.hover);
                    }

                    let vx = rr.x + 10.0;
                    self.draw_process_icon(
                        &row.exe_path,
                        Rect::new(vx, rr.y + (self.row_height() - 18.0) * 0.5, 18.0, 18.0),
                    );
                    self.painter.draw_text(
                        &row.process_name,
                        Rect::new(vx + 26.0, rr.y, proc_w - 32.0, rr.h),
                        FontStyle::BodyMedium,
                        TextAlign::Left,
                        t.text_1,
                    );

                    let mut rx = vx + proc_w;
                    self.painter.draw_text(
                        format_text(&mut label_buf, format_args!("{}", row.pid)),
                        Rect::new(rx, rr.y, pid_w, rr.h),
                        FontStyle::Mono,
                        TextAlign::Center,
                        t.text_3,
                    );
                    rx += pid_w;

                    let status_txt = if row.is_suspended {
                        "已挂起"
                    } else if !row.service_name.is_empty() {
                        format_text(
                            &mut self.fmt_buf,
                            format_args!("{} · {}", row.app_type, row.service_name),
                        )
                    } else {
                        row.app_type
                    };
                    self.painter.draw_text(
                        status_txt,
                        Rect::new(rx + 4.0, rr.y, (type_w - 8.0).max(20.0), rr.h),
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_2,
                    );
                    rx += type_w;

                    let path_txt = if !row.matched_target.is_empty() {
                        row.matched_target.as_str()
                    } else if !row.exe_path.is_empty() {
                        row.exe_path.as_str()
                    } else {
                        "—"
                    };
                    self.painter.draw_text(
                        path_txt,
                        Rect::new(rx + 12.0, rr.y, (path_w - 18.0).max(20.0), rr.h),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_3,
                    );
                    rx += path_w;

                    let act_start = (rx + (act_w - 118.0) * 0.5).round();
                    let detail_r = Rect::new(act_start, rr.y, 56.0, rr.h);
                    let kill_r = Rect::new(act_start + 62.0, rr.y, 56.0, rr.h);
                    self.painter.draw_text(
                        "查看详情",
                        detail_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_2,
                    );
                    self.painter.draw_text(
                        "结束任务",
                        kill_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        if row.pid > 4 { t.danger } else { t.text_3 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: detail_r,
                        action: UiAction::OpenProInspectorPid(row.pid),
                    });
                    if row.pid > 4 {
                        self.hit_regions.push(HitRegion {
                            rect: kill_r,
                            action: UiAction::EndProcessPid(row.pid),
                        });
                    }
                    self.dbl_regions.push(DoubleClickRegion {
                        rect: rr,
                        action: DoubleClickAction::OpenProInspector(row.pid),
                    });
                    let title_start = self.context_titles.len();
                    let _ = write!(
                        self.context_titles,
                        "{} · PID {}",
                        row.process_name, row.pid
                    );
                    self.rclick_regions.push(RClickRegion {
                        rect: rr,
                        title: title_start..self.context_titles.len(),
                        target: ContextTarget::Process {
                            pid: row.pid,
                            has_children: false,
                            is_expanded: false,
                            is_suspended: row.is_suspended,
                            has_exe: !row.exe_path.is_empty(),
                            has_window: state
                                .latest
                                .as_ref()
                                .and_then(|s| {
                                    self.process_indices
                                        .get(&row.pid)
                                        .and_then(|&i| s.processes.get(i))
                                })
                                .is_some_and(|p| !p.window_title.is_empty()),
                            is_watched: state.is_process_watched(&row.exe_path, &row.process_name),
                            is_explorer: row.process_name.eq_ignore_ascii_case("explorer.exe"),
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
                self.hunter_lockers = lockers;
            }
            HunterMode::Port => {
                let proto_w = 56.0;
                let addr_w = self.col_w(4, 0, 178.0);
                let state_w = self.col_w(4, 1, 86.0);
                let (pid_w, act_w) = (68.0, 132.0);
                let proc_w = (hdr.w - proto_w - addr_w - state_w - pid_w - act_w).max(80.0);

                self.painter.draw_text(
                    "协议",
                    Rect::new(hdr.x, hdr.y, proto_w, hdr.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
                let mut cx = hdr.x + proto_w;
                self.draw_static_col_divider(cx, hdr);
                self.painter.draw_text(
                    "本地地址:端口",
                    Rect::new(cx, hdr.y, addr_w, hdr.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
                let c0 = ColSide {
                    col_idx: 0,
                    default_w: 178.0,
                    min_w: 120.0,
                    max_w: 720.0,
                };
                let c1 = ColSide {
                    col_idx: 1,
                    default_w: 86.0,
                    min_w: 56.0,
                    max_w: 320.0,
                };
                cx += addr_w;
                self.push_col_divider(cx, hdr, 4, Some(c0), Some(c1));
                self.painter.draw_text(
                    "状态",
                    Rect::new(cx, hdr.y, state_w, hdr.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
                cx += state_w;
                self.push_col_divider(cx, hdr, 4, Some(c1), None);
                self.painter.draw_text(
                    "所属进程",
                    Rect::new(cx + 12.0, hdr.y, (proc_w - 12.0).max(20.0), hdr.h),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                cx += proc_w;
                self.draw_static_col_divider(cx, hdr);
                self.painter.draw_text(
                    "PID",
                    Rect::new(cx, hdr.y, pid_w, hdr.h),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    t.text_3,
                );
                cx += pid_w;
                self.draw_static_col_divider(cx, hdr);
                self.painter.draw_text(
                    "操作",
                    Rect::new(cx, hdr.y, act_w, hdr.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );

                let port_items = std::mem::take(&mut self.cached_port_items);
                let port_group_keys = std::mem::take(&mut self.port_group_keys);
                if port_items.is_empty() {
                    let msg = if self.hunter_port_input.trim().is_empty()
                        && self.port_proto_filter == PortProtoFilter::All
                        && self.port_state_filter == PortStateFilter::All
                    {
                        "当前没有监听中的 TCP/UDP 端口"
                    } else {
                        "未找到匹配的监听端口"
                    };
                    self.painter.draw_text(
                        msg,
                        self.list_scroll.viewport,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_3,
                    );
                    self.cached_port_items = port_items;
                    self.port_group_keys = port_group_keys;
                    self.cached_ports = filtered_ports;
                    self.label_buf = label_buf;
                    return;
                }

                let stride = self.row_height() + 1.0;
                self.list_scroll.content_h = port_items.len() as f32 * stride + 8.0;
                self.clamp_list_scroll(self.list_scroll.viewport.h, self.list_scroll.content_h);
                let first_idx = (self.list_scroll.offset / stride).floor().max(0.0) as usize;
                let visible_cnt = ((self.list_scroll.viewport.h / stride).ceil() as usize) + 2;
                let hit_start = self.hit_regions.len();
                let dbl_start = self.dbl_regions.len();
                let rclick_start = self.rclick_regions.len();
                let _clip = self.painter.push_clip(self.list_scroll.viewport);

                let mut group_key_idx = 0usize;
                for (idx, item) in port_items.iter().enumerate() {
                    let is_header = matches!(item, PortDisplayItem::GroupHeader { .. });
                    let current_group_key = if is_header {
                        let k = port_group_keys.get(group_key_idx).cloned();
                        group_key_idx += 1;
                        k
                    } else {
                        None
                    };
                    if idx < first_idx || idx >= first_idx + visible_cnt {
                        continue;
                    }
                    let ry = (list_y + 2.0 + idx as f32 * stride - self.list_scroll.offset).round();
                    if ry + self.row_height() < list_y || ry > body.y + body.h {
                        continue;
                    }
                    let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());

                    if let PortDisplayItem::GroupHeader {
                        process_name,
                        pid,
                        count,
                        expanded,
                    } = item
                    {
                        let hovered = !self.any_overlay_open()
                            && rr.contains(self.hover_pos.0, self.hover_pos.1);
                        if hovered {
                            self.painter.fill_rounded_rect(rr, 8.0, t.hover);
                        }
                        widgets::draw_chevron(
                            &self.painter,
                            Rect::new(rr.x + 10.0, rr.y, 18.0, rr.h),
                            *expanded,
                            if hovered { t.text_1 } else { t.text_2 },
                        );
                        let exe_path = state
                            .latest
                            .as_ref()
                            .and_then(|s| {
                                self.process_indices
                                    .get(pid)
                                    .and_then(|&i| s.processes.get(i))
                            })
                            .map(|proc| proc.exe_path.as_ref())
                            .unwrap_or("");
                        self.draw_process_icon(
                            exe_path,
                            Rect::new(
                                rr.x + 32.0,
                                rr.y + (self.row_height() - 18.0) * 0.5,
                                18.0,
                                18.0,
                            ),
                        );
                        let title = format_text(
                            &mut label_buf,
                            format_args!("{process_name} ({count} 个连接)"),
                        );
                        self.painter.draw_text(
                            title,
                            Rect::new(rr.x + 56.0, rr.y, (rr.w - 72.0).max(40.0), rr.h),
                            FontStyle::BodyMedium,
                            TextAlign::Left,
                            t.text_1,
                        );
                        if let Some(key) = current_group_key {
                            self.hit_regions.push(HitRegion {
                                rect: rr,
                                action: UiAction::TogglePortGroup(key),
                            });
                        }
                        continue;
                    }

                    let PortDisplayItem::Port(index) = *item else {
                        continue;
                    };
                    let Some(p) = state.latest.as_ref().and_then(|s| s.ports.get(index)) else {
                        continue;
                    };
                    let ctx_selected = self.is_context_hunter_port(p);
                    if ctx_selected {
                        self.painter.fill_rounded_rect(rr, 8.0, t.selected);
                        self.draw_row_accent(rr);
                    } else if !self.run_modal_open
                        && !self.context_menu.open
                        && rr.contains(self.hover_pos.0, self.hover_pos.1)
                    {
                        self.painter.fill_rounded_rect(rr, 8.0, t.hover);
                    }

                    let mut vx = rr.x + 10.0;
                    let is_v6 = p.local_addr.contains(':');
                    let proto_txt = match (p.protocol, is_v6) {
                        (PortProtocol::Tcp, false) => "TCP",
                        (PortProtocol::Tcp, true) => "TCPv6",
                        (PortProtocol::Udp, false) => "UDP",
                        (PortProtocol::Udp, true) => "UDPv6",
                    };
                    let proto_badge_w = if is_v6 { 46.0 } else { 38.0 };
                    let proto_badge_x = (vx + (proto_w - proto_badge_w) * 0.5).round();
                    self.draw_mini_badge(
                        Rect::new(proto_badge_x, rr.y + 8.0, proto_badge_w, 20.0),
                        proto_txt,
                    );
                    vx += proto_w;

                    let addr_port = format_text(
                        &mut self.fmt_buf,
                        format_args!("{}:{}", p.local_addr, p.local_port),
                    );
                    self.painter.draw_text(
                        addr_port,
                        Rect::new(vx + 4.0, rr.y, (addr_w - 8.0).max(20.0), rr.h),
                        FontStyle::SmallMono,
                        TextAlign::Center,
                        t.text_1,
                    );
                    vx += addr_w;

                    self.painter.draw_text(
                        p.state,
                        Rect::new(vx, rr.y, state_w, rr.h),
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_3,
                    );
                    vx += state_w;

                    let exe_path = state
                        .latest
                        .as_ref()
                        .and_then(|s| {
                            self.process_indices
                                .get(&p.pid)
                                .and_then(|&i| s.processes.get(i))
                        })
                        .map(|proc| proc.exe_path.as_ref())
                        .unwrap_or("");
                    self.draw_process_icon(
                        exe_path,
                        Rect::new(
                            vx + 12.0,
                            rr.y + (self.row_height() - 18.0) * 0.5,
                            18.0,
                            18.0,
                        ),
                    );
                    self.painter.draw_text(
                        &p.process_name,
                        Rect::new(vx + 38.0, rr.y, (proc_w - 44.0).max(20.0), rr.h),
                        FontStyle::BodyMedium,
                        TextAlign::Left,
                        t.text_1,
                    );
                    vx += proc_w;

                    self.painter.draw_text(
                        format_text(&mut label_buf, format_args!("{}", p.pid)),
                        Rect::new(vx, rr.y, pid_w, rr.h),
                        FontStyle::Mono,
                        TextAlign::Center,
                        t.text_3,
                    );
                    vx += pid_w;

                    let act_start = (vx + (act_w - 118.0) * 0.5).round();
                    let detail_r = Rect::new(act_start, rr.y, 56.0, rr.h);
                    let release_r = Rect::new(act_start + 62.0, rr.y, 56.0, rr.h);
                    self.painter.draw_text(
                        "查看详情",
                        detail_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_2,
                    );
                    self.painter.draw_text(
                        "释放端口",
                        release_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        if p.pid > 4 { t.danger } else { t.text_3 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: detail_r,
                        action: UiAction::OpenProInspectorPid(p.pid),
                    });
                    if p.pid > 4 {
                        self.hit_regions.push(HitRegion {
                            rect: release_r,
                            action: UiAction::KillPortPid(p.pid),
                        });
                    }
                    self.dbl_regions.push(DoubleClickRegion {
                        rect: rr,
                        action: DoubleClickAction::OpenProInspector(p.pid),
                    });
                    let title_start = self.context_titles.len();
                    let _ = write!(
                        self.context_titles,
                        ":{} · {}",
                        p.local_port, p.process_name
                    );
                    let local_addr = if let Some(cached) = self
                        .port_addr_cache
                        .iter()
                        .find(|addr| addr.as_ref() == p.local_addr.as_str())
                    {
                        Arc::clone(cached)
                    } else {
                        let addr: Arc<str> = Arc::from(p.local_addr.as_str());
                        if self.port_addr_cache.len() < 64 {
                            self.port_addr_cache.push(Arc::clone(&addr));
                        }
                        addr
                    };
                    self.rclick_regions.push(RClickRegion {
                        rect: rr,
                        title: title_start..self.context_titles.len(),
                        target: ContextTarget::HunterPort {
                            key: PortKey {
                                protocol: p.protocol,
                                local_addr,
                                local_port: p.local_port,
                                pid: p.pid,
                            },
                            is_tcp: p.protocol == PortProtocol::Tcp,
                        },
                    });
                }
                if self.context_menu.open
                    && let Some(ContextAnchor::HunterPort(key)) = &self.context_menu.anchor
                    && state.latest.as_ref().is_none_or(|snap| {
                        !filtered_ports
                            .iter()
                            .any(|&i| snap.ports.get(i).is_some_and(|p| key.matches(p)))
                    })
                {
                    self.close_context_menu();
                    self.show_toast("目标端口已不存在，已取消菜单");
                }
                drop(_clip);
                self.clip_regions_since(
                    hit_start,
                    dbl_start,
                    rclick_start,
                    self.list_scroll.viewport,
                );
                self.cached_port_items = port_items;
                self.port_group_keys = port_group_keys;
                self.cached_ports = filtered_ports;
            }
        }
        self.label_buf = label_buf;
    }
}
