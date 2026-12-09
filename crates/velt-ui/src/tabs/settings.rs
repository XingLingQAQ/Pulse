//! Settings tab and category pages.

use crate::painter::{FontStyle, Rect, TextAlign};
use crate::theme::{AccentColor, ThemeMode};
use crate::*;
use velt_core::{CloseBehavior, PriorityClass, RuleAction};
use velt_state::AppState;

impl VeltUi {
    pub(crate) fn draw_settings_tab(&mut self, r: Rect, state: &AppState) {
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let t = self.theme;
        let body = self.draw_page_header(r, "设置", "外观、系统接管、自动规则与渲染配置", "");

        let pw = (body.w - 48.0).clamp(260.0, 820.0);
        let px = (body.x + (body.w - pw) * 0.5).floor();

        // Fixed category anchor navigation bar covering all 6 real settings sections
        let anchor_bar = Rect::new(body.x, body.y, body.w, 38.0);
        self.painter.draw_line(
            anchor_bar.x,
            anchor_bar.y + anchor_bar.h - 0.5,
            anchor_bar.x + anchor_bar.w,
            anchor_bar.y + anchor_bar.h - 0.5,
            1.0,
            t.border,
        );
        let sections = ["外观", "浮窗", "系统", "渲染", "更新", "规则"];
        let active_sec = self.settings_category.min(sections.len() - 1);
        let mut ax = px;
        let anchor_w = ((pw - 5.0 * 6.0) / 6.0).clamp(40.0, 64.0).floor();
        let ay = anchor_bar.y + 6.0;
        let anchor_target_x = px + active_sec as f32 * (anchor_w + 6.0);
        self.settings_anchor_target = anchor_target_x;
        let slid_x = *self.settings_anchor_x.get_or_insert(anchor_target_x);
        for (idx, lbl) in sections.iter().enumerate() {
            let ar = Rect::new(ax, ay, anchor_w, 26.0);
            let is_act = idx == active_sec;
            let is_hov =
                !self.any_overlay_open() && ar.contains(self.hover_pos.0, self.hover_pos.1);
            if !is_act {
                self.painter
                    .fill_rounded_rect(ar, 7.0, if is_hov { t.hover } else { t.subtle });
            }
            if idx == 0 {
                self.painter.fill_rounded_rect(
                    Rect::new(slid_x.round(), ay, anchor_w, 26.0),
                    7.0,
                    t.accent,
                );
            }
            self.painter.draw_text(
                lbl,
                ar,
                if is_act {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Small
                },
                TextAlign::Center,
                if is_act { t.accent_inv } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: ar,
                action: UiAction::JumpSettingsSection(idx),
            });
            ax += anchor_w + 6.0;
        }

        let scroll_body = Rect::new(
            body.x,
            body.y + anchor_bar.h,
            body.w,
            (body.h - anchor_bar.h).max(1.0),
        );
        self.list_scroll.viewport = scroll_body;
        let content_top = scroll_body.y + 18.0;
        let mut y = content_top - self.list_scroll.offset;

        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let _clip = self.painter.push_clip(scroll_body);

        match active_sec {
            0 => {
                self.painter.draw_text(
                    "外观与样式",
                    Rect::new(px, y, pw, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                y += 22.0;

                let c1_r0_h = Self::setting_seg_row_h(pw, 152.0, 240.0);
                let c1_r1_h = Self::accent_pills_row_h(pw);
                let c1_r2_h = Self::setting_seg_row_h(pw, 234.0, 240.0);
                let c1_r3_h = Self::setting_seg_row_h(pw, 168.0, 240.0);
                let c1_r4_h = Self::setting_seg_row_h(pw, 162.0, 200.0);
                let c1_r5_h = Self::setting_seg_row_h(pw, 288.0, 220.0);
                let c1_r6_h = Self::setting_seg_row_h(pw, 100.0, 220.0);
                let c1_r7_h = Self::setting_seg_row_h(pw, 258.0, 340.0);
                let c1_r8_h = 58.0;
                let c1_r8b_h = 58.0;
                let c1_r9_h = 58.0;
                let c1_r10_h = 58.0;
                let c1_r11_h = Self::setting_seg_row_h(pw, 294.0, 340.0);
                let c1_r1_custom_h = 54.0;
                let card1_h = c1_r0_h
                    + c1_r1_h
                    + c1_r1_custom_h
                    + c1_r2_h
                    + c1_r3_h
                    + c1_r4_h
                    + c1_r5_h
                    + c1_r6_h
                    + c1_r7_h
                    + c1_r8_h
                    + c1_r8b_h
                    + c1_r9_h
                    + c1_r10_h
                    + c1_r11_h;
                let card1 = Rect::new(px, y, pw, card1_h);
                self.painter.fill_rounded_rect(card1, 10.0, t.panel);
                self.painter.stroke_rounded_rect(card1, 10.0, 1.0, t.border);

                let mut cy = y;
                self.draw_setting_row_seg(
                    Rect::new(px, cy, pw, c1_r0_h),
                    "主题模式",
                    "浅色或深色外观主题",
                    &[
                        (
                            "浅色",
                            t.mode == ThemeMode::Light,
                            UiAction::SetThemeDark(false),
                        ),
                        (
                            "深色",
                            t.mode == ThemeMode::Dark,
                            UiAction::SetThemeDark(true),
                        ),
                    ],
                    152.0,
                );
                cy += c1_r0_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_accent_pills_row(Rect::new(px, cy, pw, c1_r1_h));
                cy += c1_r1_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                // Compact custom HEX accent color row
                let cust_r = Rect::new(px, cy, pw, c1_r1_custom_h);
                self.painter.draw_text(
                    "自定义 HEX 色值",
                    Rect::new(cust_r.x + 16.0, cust_r.y + 9.0, 160.0, 18.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "输入 6 位十六进制颜色，例如 #3B82F6",
                    Rect::new(
                        cust_r.x + 16.0,
                        cust_r.y + 28.0,
                        (pw - 220.0).max(80.0),
                        16.0,
                    ),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let apply_r = Rect::new(cust_r.x + pw - 16.0 - 52.0, cust_r.y + 13.0, 52.0, 28.0);
                let hex_inp_r = Rect::new(apply_r.x - 8.0 - 94.0, cust_r.y + 13.0, 94.0, 28.0);
                let preview_cx = hex_inp_r.x - 16.0;
                let preview_cy = cust_r.y + 27.0;
                self.painter
                    .fill_circle(preview_cx, preview_cy, 7.0, t.accent);
                let custom_accent_focused = self.is_input_focused(FocusedInput::CustomAccent);
                self.painter.fill_rounded_rect(
                    hex_inp_r,
                    7.0,
                    if custom_accent_focused {
                        t.surface
                    } else {
                        t.subtle
                    },
                );
                self.painter.stroke_rounded_rect(
                    hex_inp_r,
                    7.0,
                    1.0,
                    if custom_accent_focused {
                        t.accent
                    } else {
                        t.border
                    },
                );
                self.draw_text_with_caret(
                    &self.custom_accent_input,
                    "#2563EB",
                    Rect::new(
                        hex_inp_r.x + 8.0,
                        hex_inp_r.y,
                        hex_inp_r.w - 16.0,
                        hex_inp_r.h,
                    ),
                    FontStyle::SmallMono,
                    custom_accent_focused,
                    1.0,
                );
                self.hit_regions.push(HitRegion {
                    rect: hex_inp_r,
                    action: UiAction::FocusCustomAccentInput,
                });
                self.text_input_rects.push(hex_inp_r);
                self.draw_outline_btn(
                    apply_r,
                    "应用",
                    self.accent_color == AccentColor::Custom,
                    false,
                    UiAction::ApplyCustomAccent,
                );
                cy += c1_r1_custom_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, cy, pw, c1_r2_h),
                    "列表行密度",
                    "调整进程、服务、启动项等列表的行高间距",
                    &[
                        (
                            "紧凑 28px",
                            self.row_density == 0,
                            UiAction::SetRowDensity(0),
                        ),
                        (
                            "标准 34px",
                            self.row_density == 1,
                            UiAction::SetRowDensity(1),
                        ),
                        (
                            "舒适 40px",
                            self.row_density == 2,
                            UiAction::SetRowDensity(2),
                        ),
                    ],
                    234.0,
                );
                cy += c1_r2_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, cy, pw, c1_r3_h),
                    "界面字号缩放",
                    "按比例缩放界面文字大小，即时生效",
                    &[
                        (
                            "95%",
                            self.font_scale_pct == 95,
                            UiAction::SetFontScalePct(95),
                        ),
                        (
                            "100%",
                            self.font_scale_pct == 100,
                            UiAction::SetFontScalePct(100),
                        ),
                        (
                            "110%",
                            self.font_scale_pct == 110,
                            UiAction::SetFontScalePct(110),
                        ),
                    ],
                    168.0,
                );
                cy += c1_r3_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, cy, pw, c1_r4_h),
                    "刷新频率",
                    "系统快照采样间隔",
                    &[
                        (
                            "0.5 秒",
                            self.sample_interval_ms == 500,
                            UiAction::SetSampleInterval(500),
                        ),
                        (
                            "1 秒",
                            self.sample_interval_ms == 1000,
                            UiAction::SetSampleInterval(1000),
                        ),
                        (
                            "2 秒",
                            self.sample_interval_ms == 2000,
                            UiAction::SetSampleInterval(2000),
                        ),
                    ],
                    162.0,
                );
                cy += c1_r4_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, cy, pw, c1_r5_h),
                    "托盘图标样式",
                    "选择系统托盘实时动态图标样式（CPU ≥ 80% 自动切换琥珀警示色）",
                    &[
                        (
                            "应用图标",
                            self.tray_icon_style == velt_core::TrayIconStyle::AppIcon,
                            UiAction::SetTrayIconStyle(velt_core::TrayIconStyle::AppIcon),
                        ),
                        (
                            "实时走势",
                            self.tray_icon_style == velt_core::TrayIconStyle::Sparkline,
                            UiAction::SetTrayIconStyle(velt_core::TrayIconStyle::Sparkline),
                        ),
                        (
                            "占比柱",
                            self.tray_icon_style == velt_core::TrayIconStyle::Bar,
                            UiAction::SetTrayIconStyle(velt_core::TrayIconStyle::Bar),
                        ),
                        (
                            "实时数字",
                            self.tray_icon_style == velt_core::TrayIconStyle::Number,
                            UiAction::SetTrayIconStyle(velt_core::TrayIconStyle::Number),
                        ),
                    ],
                    288.0,
                );
                cy += c1_r5_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                let def_tab_name = match self.default_tab {
                    1 => "性能",
                    2 => "启动应用",
                    3 => "用户",
                    4 => "服务",
                    5 => "占用与端口",
                    6 => "内存清理",
                    7 => "个性化设置",
                    _ => "进程",
                };
                let dt_row = Rect::new(px, cy, pw, c1_r6_h);
                let dt_stacked = c1_r6_h > 60.0;
                let dt_text_w = if dt_stacked {
                    dt_row.w - 32.0
                } else {
                    dt_row.w - 148.0
                };
                self.painter.draw_text(
                    "默认启动页面",
                    Rect::new(dt_row.x + 16.0, dt_row.y + 10.0, dt_text_w, 18.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "打开 Velt 时默认进入的标签页",
                    Rect::new(dt_row.x + 16.0, dt_row.y + 30.0, dt_text_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let dt_btn_r = if dt_stacked {
                    Rect::new(dt_row.x + 16.0, dt_row.y + 50.0, 100.0, 28.0)
                } else {
                    Rect::new(dt_row.x + dt_row.w - 116.0, dt_row.y + 14.0, 100.0, 30.0)
                };
                self.draw_outline_btn(
                    dt_btn_r,
                    def_tab_name,
                    false,
                    false,
                    UiAction::CycleDefaultTab,
                );
                cy += c1_r6_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, cy, pw, c1_r7_h),
                    "关闭主窗口时",
                    "每次询问，或直接最小化到系统托盘（释放画布省内存）/ 直接退出",
                    &[
                        (
                            "每次询问",
                            self.close_behavior == CloseBehavior::Ask,
                            UiAction::SetCloseBehavior(CloseBehavior::Ask),
                        ),
                        (
                            "最小化到托盘",
                            self.close_behavior == CloseBehavior::MinimizeToTray,
                            UiAction::SetCloseBehavior(CloseBehavior::MinimizeToTray),
                        ),
                        (
                            "直接退出",
                            self.close_behavior == CloseBehavior::Exit,
                            UiAction::SetCloseBehavior(CloseBehavior::Exit),
                        ),
                    ],
                    258.0,
                );
                cy += c1_r7_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, cy, pw, c1_r8_h),
                    "主窗口始终置顶",
                    "保持 Velt 主窗口位于其他普通窗口之上",
                    self.always_on_top,
                    UiAction::ToggleAlwaysOnTop,
                );
                cy += c1_r8_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, cy, pw, c1_r8b_h),
                    "隐藏到托盘时释放内存",
                    "关闭或最小化到系统托盘时释放图形缓存并归还闲置物理内存",
                    self.trim_on_tray_hide,
                    UiAction::ToggleTrimOnTrayHide,
                );
                cy += c1_r8b_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, cy, pw, c1_r9_h),
                    "悬停暂停排序",
                    "鼠标悬停在进程列表时保持行序稳定，移出后恢复实时排序",
                    self.hover_pause_sort,
                    UiAction::ToggleHoverPauseSort,
                );
                cy += c1_r9_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.painter.draw_text(
                    "进程列表显示列",
                    Rect::new(px + 16.0, cy + 10.0, pw - 140.0, 20.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "自定义进程页显示的常规列与扩展性能列",
                    Rect::new(px + 16.0, cy + 31.0, pw - 140.0, 18.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let col_btn_r = Rect::new(px + pw - 104.0, cy + 16.0, 88.0, 26.0);
                self.draw_outline_btn(col_btn_r, "选择列…", false, false, UiAction::OpenColPicker);
                cy += c1_r10_h;
                self.painter
                    .draw_line(px, cy + 0.5, px + pw, cy + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, cy, pw, c1_r11_h),
                    "字节单位显示",
                    "切换内存、存储容量、传输速率与图表刻度的进制与后缀",
                    &[
                        (
                            "传统 (KB/MB)",
                            self.byte_unit == ByteUnit::Legacy,
                            UiAction::SetByteUnit(ByteUnit::Legacy),
                        ),
                        (
                            "二进制 (KiB)",
                            self.byte_unit == ByteUnit::BinaryIec,
                            UiAction::SetByteUnit(ByteUnit::BinaryIec),
                        ),
                        (
                            "十进制 (kB)",
                            self.byte_unit == ByteUnit::DecimalSi,
                            UiAction::SetByteUnit(ByteUnit::DecimalSi),
                        ),
                    ],
                    294.0,
                );
                y += card1_h;
            }
            1 => {
                self.painter.draw_text(
                    "桌面浮窗",
                    Rect::new(px, y, pw, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                y += 22.0;
                let item_pills = [
                    (
                        "CPU",
                        self.floating_pill_show_cpu,
                        UiAction::ToggleFloatingPillShowCpu,
                        46.0,
                    ),
                    (
                        "内存",
                        self.floating_pill_show_mem,
                        UiAction::ToggleFloatingPillShowMem,
                        46.0,
                    ),
                    (
                        "网速",
                        self.floating_pill_show_net,
                        UiAction::ToggleFloatingPillShowNet,
                        46.0,
                    ),
                    (
                        "GPU",
                        self.floating_pill_show_gpu,
                        UiAction::ToggleFloatingPillShowGpu,
                        46.0,
                    ),
                    (
                        "进度条",
                        self.floating_pill_show_bars,
                        UiAction::ToggleFloatingPillShowBars,
                        56.0,
                    ),
                ];
                let total_pills_w: f32 = item_pills.iter().map(|p| p.3).sum::<f32>() + 4.0 * 6.0;
                let p_r0_h = 58.0;
                let p_r1_h = Self::setting_seg_row_h(pw, 222.0, 260.0);
                let p_r2_h = Self::setting_seg_row_h(pw, 212.0, 250.0);
                let p_r3_h = Self::setting_seg_row_h(pw, total_pills_w, 250.0);
                let p_r4_h = 58.0;
                let p_r5_h = 58.0;
                let p_r6_h = 58.0;
                let p_r7_h = 58.0;
                let p_r8_h = Self::setting_seg_row_h(pw, 176.0, 220.0);
                let p_r9_h = 58.0;
                let pill_card_h = p_r0_h
                    + p_r1_h
                    + p_r2_h
                    + p_r3_h
                    + p_r4_h
                    + p_r5_h
                    + p_r6_h
                    + p_r7_h
                    + p_r8_h
                    + p_r9_h;
                let pill_card = Rect::new(px, y, pw, pill_card_h);
                self.painter.fill_rounded_rect(pill_card, 10.0, t.panel);
                self.painter
                    .stroke_rounded_rect(pill_card, 10.0, 1.0, t.border);

                let mut py = y;
                self.draw_setting_row_switch(
                    Rect::new(px, py, pw, p_r0_h),
                    "开启桌面浮窗",
                    "独立置顶监控浮窗，支持双击呼出主窗口与右键自定义菜单",
                    self.floating_pill_enabled,
                    UiAction::ToggleFloatingPill,
                );
                py += p_r0_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, py, pw, p_r1_h),
                    "浮窗样式",
                    "紧凑胶囊 / 双行卡片（含快捷清理）/ 24px 窄条",
                    &[
                        (
                            "紧凑胶囊",
                            self.floating_pill_style == 0,
                            UiAction::SetFloatingPillStyle(0),
                        ),
                        (
                            "双行卡片",
                            self.floating_pill_style == 1,
                            UiAction::SetFloatingPillStyle(1),
                        ),
                        (
                            "微标条",
                            self.floating_pill_style == 2,
                            UiAction::SetFloatingPillStyle(2),
                        ),
                    ],
                    222.0,
                );
                py += p_r1_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, py, pw, p_r2_h),
                    "浮窗透明度",
                    "通过 WS_EX_LAYERED 调节浮窗整体不透明度",
                    &[
                        (
                            "100%",
                            self.floating_pill_opacity == 100,
                            UiAction::SetFloatingPillOpacity(100),
                        ),
                        (
                            "92%",
                            self.floating_pill_opacity == 92,
                            UiAction::SetFloatingPillOpacity(92),
                        ),
                        (
                            "82%",
                            self.floating_pill_opacity == 82,
                            UiAction::SetFloatingPillOpacity(82),
                        ),
                        (
                            "72%",
                            self.floating_pill_opacity == 72,
                            UiAction::SetFloatingPillOpacity(72),
                        ),
                    ],
                    212.0,
                );
                py += p_r2_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                // Display items row (CPU / MEM / NET / GPU / BARS)
                let items_row = Rect::new(px, py, pw, p_r3_h);
                let items_stacked = p_r3_h > 60.0;
                let items_text_w = if items_stacked {
                    items_row.w - 32.0
                } else {
                    items_row.w - total_pills_w - 48.0
                };
                self.painter.draw_text(
                    "显示指标项",
                    Rect::new(items_row.x + 16.0, items_row.y + 10.0, items_text_w, 18.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "自由开关浮窗内显示的指标与迷你进度条",
                    Rect::new(items_row.x + 16.0, items_row.y + 30.0, items_text_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let (mut ipx, ipy) = if items_stacked {
                    (items_row.x + 16.0, items_row.y + 50.0)
                } else {
                    (
                        items_row.x + items_row.w - 16.0 - total_pills_w,
                        items_row.y + 15.0,
                    )
                };
                for (lbl, on, act, bw) in item_pills {
                    self.draw_outline_btn(Rect::new(ipx, ipy, bw, 28.0), lbl, on, false, act);
                    ipx += bw + 6.0;
                }
                py += p_r3_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, py, pw, p_r4_h),
                    "锁定浮窗位置",
                    "开启后禁止左键拖拽移动浮窗，防止误触",
                    self.floating_pill_locked,
                    UiAction::ToggleFloatingPillLocked,
                );
                py += p_r4_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, py, pw, p_r9_h),
                    "浮窗鼠标穿透",
                    "在桌面浮窗模式下不拦截鼠标点击，操作直接穿透至下方窗口",
                    self.pill_click_through,
                    UiAction::TogglePillClickThrough,
                );
                py += p_r9_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, py, pw, p_r5_h),
                    "拖拽贴边吸附",
                    "拖动浮窗靠近屏幕边缘时自动对齐吸附",
                    self.floating_pill_snap_edge,
                    UiAction::ToggleFloatingPillSnapEdge,
                );
                py += p_r5_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, py, pw, p_r6_h),
                    "前台全屏应用时自动隐藏",
                    "检测到全屏游戏或视频时自动隐藏浮窗，退出全屏后恢复",
                    self.floating_pill_auto_hide_fullscreen,
                    UiAction::ToggleFloatingPillAutoHide,
                );
                py += p_r6_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, py, pw, p_r7_h),
                    "固定到任务栏显示",
                    "将浮窗停靠在任务栏空闲区域，关闭后恢复桌面自由悬浮",
                    self.dock_to_taskbar,
                    UiAction::ToggleDockToTaskbar,
                );
                py += p_r7_h;
                self.painter
                    .draw_line(px, py + 0.5, px + pw, py + 0.5, 1.0, t.border);

                self.draw_setting_row_seg(
                    Rect::new(px, py, pw, p_r8_h),
                    "任务栏停靠位置",
                    "默认优先停靠在任务栏左侧，自动避让任务栏图标与托盘",
                    &[
                        (
                            "任务栏左侧",
                            self.pill_taskbar_side == 0,
                            UiAction::SetPillTaskbarSide(0),
                        ),
                        (
                            "任务栏右侧",
                            self.pill_taskbar_side == 1,
                            UiAction::SetPillTaskbarSide(1),
                        ),
                    ],
                    176.0,
                );
                y += pill_card_h;
            }
            2 => {
                self.painter.draw_text(
                    "系统集成",
                    Rect::new(px, y, pw, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                y += 22.0;
                let uac_ctrl_w = if self.is_elevated { 174.0 } else { 118.0 };
                let uac_h = Self::setting_seg_row_h(pw, uac_ctrl_w, 280.0);
                let card2_h = 58.0 * 4.0 + uac_h;
                let card2 = Rect::new(px, y, pw, card2_h);
                self.painter.fill_rounded_rect(card2, 10.0, t.panel);
                self.painter.stroke_rounded_rect(card2, 10.0, 1.0, t.border);

                let mut c2y = y;
                self.draw_setting_row_switch(
                    Rect::new(px, c2y, pw, 58.0),
                    "按处理器效用计算 CPU 占用",
                    "开启后按性能比例折算睿频与能效，关闭时与常规系统监控一致",
                    self.cpu_use_utility,
                    UiAction::ToggleCpuUseUtility,
                );
                c2y += 58.0;
                self.painter
                    .draw_line(px, c2y + 0.5, px + pw, c2y + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, c2y, pw, 58.0),
                    "开机自启动",
                    "登录后自动启动，使用普通权限",
                    self.launch_at_startup,
                    UiAction::ToggleLaunchAtStartup,
                );
                c2y += 58.0;
                self.painter
                    .draw_line(px, c2y + 0.5, px + pw, c2y + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, c2y, pw, 58.0),
                    "高权限开机自启（免 UAC）",
                    "登录后以管理员身份启动，不再弹出确认；开启后替代普通自启",
                    self.elevated_autostart,
                    UiAction::ToggleElevatedAutostart,
                );
                c2y += 58.0;
                self.painter
                    .draw_line(px, c2y + 0.5, px + pw, c2y + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, c2y, pw, 58.0),
                    "设为默认任务管理器",
                    "按 Ctrl+Shift+Esc 时启动 Velt；可用 velt.exe --recover-taskmgr 恢复",
                    self.ifeo_enabled,
                    UiAction::ToggleIfeo,
                );
                c2y += 58.0;
                self.painter
                    .draw_line(px, c2y + 0.5, px + pw, c2y + 0.5, 1.0, t.border);

                let uac_row = Rect::new(px, c2y, pw, uac_h);
                let uac_stacked = uac_h > 60.0;
                let uac_text_w = if uac_stacked {
                    uac_row.w - 32.0
                } else {
                    uac_row.w - uac_ctrl_w - 48.0
                };
                self.painter.draw_text(
                    "管理员权限",
                    Rect::new(uac_row.x + 16.0, uac_row.y + 10.0, uac_text_w, 18.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "读取完整系统进程命令行、内核句柄与修改服务/启动项需要提权",
                    Rect::new(uac_row.x + 16.0, uac_row.y + 30.0, uac_text_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                if self.is_elevated {
                    let badge_r = if uac_stacked {
                        Rect::new(uac_row.x + 16.0, uac_row.y + 52.0, 174.0, 24.0)
                    } else {
                        Rect::new(uac_row.x + uac_row.w - 190.0, uac_row.y + 17.0, 174.0, 24.0)
                    };
                    self.painter.fill_rounded_rect(badge_r, 6.0, t.accent_soft);
                    self.painter.draw_text(
                        "当前权限：管理员（已提权）",
                        badge_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_1,
                    );
                } else {
                    let uac_btn_r = if uac_stacked {
                        Rect::new(uac_row.x + 16.0, uac_row.y + 50.0, 118.0, 28.0)
                    } else {
                        Rect::new(uac_row.x + uac_row.w - 134.0, uac_row.y + 14.0, 118.0, 30.0)
                    };
                    self.draw_outline_btn(
                        uac_btn_r,
                        "以管理员身份重启",
                        false,
                        false,
                        UiAction::RequestElevation,
                    );
                }
                y += card2_h;
            }
            3 => {
                self.painter.draw_text(
                    "渲染与诊断",
                    Rect::new(px, y, pw, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                y += 22.0;
                let c3_r0b_h = 58.0;
                let c3_r0_h = Self::setting_seg_row_h(pw, 204.0, 260.0);
                let c3_r1_h = 58.0;
                let card3_h = c3_r0b_h + c3_r0_h + c3_r1_h;
                let card3 = Rect::new(px, y, pw, card3_h);
                self.painter.fill_rounded_rect(card3, 10.0, t.panel);
                self.painter.stroke_rounded_rect(card3, 10.0, 1.0, t.border);

                let pref = self.painter.render_preference();
                let hw_accel = pref != RenderPreference::Software;
                self.draw_setting_row_switch(
                    Rect::new(px, y, pw, c3_r0b_h),
                    "硬件加速",
                    "使用 Direct2D 硬件加速绘制；关闭后立即回退为纯 CPU 软件渲染",
                    hw_accel,
                    UiAction::ToggleHardwareAcceleration,
                );
                self.painter.draw_line(
                    px,
                    y + c3_r0b_h + 0.5,
                    px + pw,
                    y + c3_r0b_h + 0.5,
                    1.0,
                    t.border,
                );

                self.draw_setting_row_seg(
                    Rect::new(px, y + c3_r0b_h, pw, c3_r0_h),
                    "图形渲染",
                    format_text(
                        &mut label_buf,
                        format_args!(
                            "当前: {} · 无独立显卡或远程桌面时自动切换软件渲染",
                            self.painter.backend().label()
                        ),
                    ),
                    &[
                        (
                            "自动",
                            pref == RenderPreference::Auto,
                            UiAction::SetRenderPref(RenderPreference::Auto),
                        ),
                        (
                            "硬件加速",
                            pref == RenderPreference::Hardware,
                            UiAction::SetRenderPref(RenderPreference::Hardware),
                        ),
                        (
                            "软件渲染",
                            pref == RenderPreference::Software,
                            UiAction::SetRenderPref(RenderPreference::Software),
                        ),
                    ],
                    204.0,
                );
                self.painter.draw_line(
                    px,
                    y + c3_r0b_h + c3_r0_h + 0.5,
                    px + pw,
                    y + c3_r0b_h + c3_r0_h + 0.5,
                    1.0,
                    t.border,
                );

                let about_row = Rect::new(px, y + c3_r0b_h + c3_r0_h, pw, c3_r1_h);
                let self_mem = state
                    .latest
                    .as_ref()
                    .map(|s| {
                        format_mem_unit_into(
                            &mut self.fmt_buf,
                            s.summary.self_private_bytes,
                            self.byte_unit,
                        )
                    })
                    .unwrap_or("—");
                self.painter.draw_text(
                    "关于 Velt",
                    Rect::new(
                        about_row.x + 16.0,
                        about_row.y + 10.0,
                        about_row.w - 88.0,
                        18.0,
                    ),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    format_text(
                        &mut label_buf,
                        format_args!("v{} · 自身内存占用 {self_mem}", env!("CARGO_PKG_VERSION")),
                    ),
                    Rect::new(
                        about_row.x + 16.0,
                        about_row.y + 30.0,
                        about_row.w - 88.0,
                        16.0,
                    ),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    t.text_3,
                );
                let arch_label = if cfg!(target_arch = "aarch64") {
                    "ARM64"
                } else {
                    "x64"
                };
                self.painter.draw_text(
                    arch_label,
                    Rect::new(
                        about_row.x + about_row.w - 64.0,
                        about_row.y + 18.0,
                        48.0,
                        22.0,
                    ),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    t.text_3,
                );
                y += card3_h;
            }
            4 => {
                // Group: 版本与更新
                self.painter.draw_text(
                    "版本与更新",
                    Rect::new(px, y, pw, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                y += 22.0;

                let (upd_desc, upd_ctrl_w): (&str, f32) = match &self.update_status {
                    UpdateStatus::Idle => (
                        concat!("当前版本 v", env!("CARGO_PKG_VERSION"), " · 尚未检查更新"),
                        104.0,
                    ),
                    UpdateStatus::Checking => (
                        concat!(
                            "当前版本 v",
                            env!("CARGO_PKG_VERSION"),
                            " · 正在检查更新..."
                        ),
                        84.0,
                    ),
                    UpdateStatus::UpToDate { latest_tag } => (
                        format_text(
                            &mut label_buf,
                            format_args!(
                                "当前版本 v{} · 已是最新版本 ({latest_tag})",
                                env!("CARGO_PKG_VERSION")
                            ),
                        ),
                        104.0,
                    ),
                    UpdateStatus::Available {
                        latest_tag,
                        download_url: _,
                        summary,
                        ..
                    } => {
                        let desc = if summary.is_empty() {
                            format_text(&mut label_buf, format_args!("发现新版本 {latest_tag}"))
                        } else {
                            format_text(
                                &mut label_buf,
                                format_args!("发现新版本 {latest_tag} · {summary}"),
                            )
                        };
                        (desc, 84.0 + 8.0 + 92.0)
                    }
                    UpdateStatus::Downloading { latest_tag } => (
                        format_text(&mut label_buf, format_args!("正在下载更新 {latest_tag}...")),
                        84.0,
                    ),
                    UpdateStatus::ReadyToRestart { latest_tag } => (
                        format_text(
                            &mut label_buf,
                            format_args!("更新 {latest_tag} 已就绪，正在重启..."),
                        ),
                        84.0,
                    ),
                    UpdateStatus::Error(err) => (
                        format_text(&mut label_buf, format_args!("检查或更新失败：{err}")),
                        104.0,
                    ),
                };
                let upd_r0_h = Self::setting_seg_row_h(pw, upd_ctrl_w, 240.0);
                let upd_card_h = upd_r0_h + 58.0 + 58.0;
                let upd_card = Rect::new(px, y, pw, upd_card_h);
                self.painter.fill_rounded_rect(upd_card, 10.0, t.panel);
                self.painter
                    .stroke_rounded_rect(upd_card, 10.0, 1.0, t.border);

                let mut uy = y;
                let upd_row = Rect::new(px, uy, pw, upd_r0_h);
                let upd_stacked = upd_r0_h > 60.0;
                let upd_text_w = if upd_stacked {
                    upd_row.w - 32.0
                } else {
                    upd_row.w - upd_ctrl_w - 48.0
                };
                self.painter.draw_text(
                    "Velt 版本更新",
                    Rect::new(upd_row.x + 16.0, upd_row.y + 10.0, upd_text_w, 18.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    upd_desc,
                    Rect::new(upd_row.x + 16.0, upd_row.y + 30.0, upd_text_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let (mut ubx, uby) = if upd_stacked {
                    (upd_row.x + 16.0, upd_row.y + 50.0)
                } else {
                    (upd_row.x + upd_row.w - 16.0 - upd_ctrl_w, upd_row.y + 15.0)
                };
                let upd_btn_kind = match &self.update_status {
                    UpdateStatus::Checking => 1,
                    UpdateStatus::Downloading { .. } => 2,
                    UpdateStatus::ReadyToRestart { .. } => 3,
                    UpdateStatus::Available { download_url, .. } => {
                        if download_url.is_some() {
                            4
                        } else {
                            5
                        }
                    }
                    UpdateStatus::Idle | UpdateStatus::UpToDate { .. } | UpdateStatus::Error(_) => {
                        0
                    }
                };
                match upd_btn_kind {
                    1 => {
                        let br = Rect::new(ubx, uby, 84.0, 28.0);
                        self.painter.fill_rounded_rect(br, 7.0, t.subtle);
                        self.painter.stroke_rounded_rect(br, 7.0, 1.0, t.border);
                        self.painter.draw_text(
                            "检查中...",
                            br,
                            FontStyle::Small,
                            TextAlign::Center,
                            t.text_3,
                        );
                    }
                    2 => {
                        let br = Rect::new(ubx, uby, 84.0, 28.0);
                        self.painter.fill_rounded_rect(br, 7.0, t.subtle);
                        self.painter.stroke_rounded_rect(br, 7.0, 1.0, t.border);
                        self.painter.draw_text(
                            "下载中...",
                            br,
                            FontStyle::Small,
                            TextAlign::Center,
                            t.text_3,
                        );
                    }
                    3 => {
                        let br = Rect::new(ubx, uby, 84.0, 28.0);
                        self.painter.fill_rounded_rect(br, 7.0, t.accent_soft);
                        self.painter.draw_text(
                            "即将重启",
                            br,
                            FontStyle::Small,
                            TextAlign::Center,
                            t.accent,
                        );
                    }
                    4 => {
                        self.draw_outline_btn(
                            Rect::new(ubx, uby, 84.0, 28.0),
                            "立即更新",
                            true,
                            false,
                            UiAction::InstallUpdate,
                        );
                        ubx += 92.0;
                        self.draw_outline_btn(
                            Rect::new(ubx, uby, 92.0, 28.0),
                            "打开发布页",
                            false,
                            false,
                            UiAction::OpenReleasePage,
                        );
                    }
                    5 => {
                        self.draw_outline_btn(
                            Rect::new(ubx, uby, 92.0, 28.0),
                            "打开发布页",
                            false,
                            false,
                            UiAction::OpenReleasePage,
                        );
                        ubx += 100.0;
                        self.draw_outline_btn(
                            Rect::new(ubx, uby, 84.0, 28.0),
                            "重新检查",
                            false,
                            false,
                            UiAction::CheckForUpdates,
                        );
                    }
                    _ => {
                        self.draw_outline_btn(
                            Rect::new(ubx, uby, 104.0, 28.0),
                            "立即检查更新",
                            false,
                            false,
                            UiAction::CheckForUpdates,
                        );
                    }
                }
                uy += upd_r0_h;
                self.painter
                    .draw_line(px, uy + 0.5, px + pw, uy + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, uy, pw, 58.0),
                    "启动时自动检查更新",
                    "启动后延迟几秒在后台静默检查一次，绝不拖慢启动",
                    self.auto_check_update,
                    UiAction::ToggleAutoCheckUpdate,
                );
                uy += 58.0;
                self.painter
                    .draw_line(px, uy + 0.5, px + pw, uy + 0.5, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, uy, pw, 58.0),
                    "发现新版本时自动更新",
                    "开启后检测到新版本时自动下载并更新",
                    self.auto_update,
                    UiAction::ToggleAutoUpdate,
                );
                y += upd_card_h;
            }
            _ => {
                // Group 4: 自动规则 (Watchdog)
                self.painter.draw_text(
                    "自动规则 (Watchdog)",
                    Rect::new(px, y, pw, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                y += 22.0;

                let btn_w = 46.0;
                let gap = 6.0;
                let total_btns_w = 5.0 * btn_w + 4.0 * gap;
                let mem_card_h = Self::setting_seg_row_h(pw, total_btns_w, 250.0);
                let mem_stacked = mem_card_h > 60.0;
                let mem_card = Rect::new(px, y, pw, mem_card_h);
                self.painter.fill_rounded_rect(mem_card, 10.0, t.panel);
                self.painter
                    .stroke_rounded_rect(mem_card, 10.0, 1.0, t.border);
                let mem_text_w = if mem_stacked {
                    pw - 32.0
                } else {
                    pw - total_btns_w - 48.0
                };
                self.painter.draw_text(
                    "物理内存自动温和清理阈值",
                    Rect::new(px + 16.0, y + 10.0, mem_text_w, 20.0),
                    FontStyle::Body,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "达到阈值时自动执行温和清理（5 分钟冷却）",
                    Rect::new(px + 16.0, y + 30.0, mem_text_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                let opts: [(Option<u8>, &str); 5] = [
                    (None, "关闭"),
                    (Some(75), "75%"),
                    (Some(80), "80%"),
                    (Some(85), "85%"),
                    (Some(90), "90%"),
                ];
                let (mut bx, by) = if mem_stacked {
                    (px + 16.0, y + 50.0)
                } else {
                    (px + pw - 16.0 - total_btns_w, y + 15.0)
                };
                for (val, lbl) in opts {
                    let br = Rect::new(bx, by, btn_w, 28.0);
                    self.draw_outline_btn(
                        br,
                        lbl,
                        self.auto_clean_mem_threshold == val,
                        false,
                        UiAction::SetAutoCleanThreshold(val),
                    );
                    bx += btn_w + gap;
                }
                y += mem_card_h + 16.0;

                let rule_rows_h = (self.rules.len() as f32 * 46.0).max(46.0);
                let add_bar_stacked = pw < 460.0;
                let add_bar_h = if add_bar_stacked { 92.0 } else { 56.0 };
                let card4_h = add_bar_h + rule_rows_h;
                let card4 = Rect::new(px, y, pw, card4_h);
                self.painter.fill_rounded_rect(card4, 10.0, t.panel);
                self.painter.stroke_rounded_rect(card4, 10.0, 1.0, t.border);

                // Add rule bar
                let add_bar = Rect::new(px, y, pw, add_bar_h);
                let inp_r = if add_bar_stacked {
                    Rect::new(add_bar.x + 14.0, add_bar.y + 12.0, pw - 28.0, 30.0)
                } else {
                    Rect::new(add_bar.x + 14.0, add_bar.y + 13.0, pw - 270.0, 30.0)
                };
                let rule_focused = self.is_input_focused(FocusedInput::RuleInput);
                self.painter.fill_rounded_rect(inp_r, 7.0, t.subtle);
                self.painter.stroke_rounded_rect(
                    inp_r,
                    7.0,
                    1.0,
                    if rule_focused { t.ink } else { t.border },
                );
                self.draw_text_with_caret(
                    &self.rule_input,
                    "进程名 (如 chrome.exe)",
                    Rect::new(inp_r.x + 10.0, inp_r.y, inp_r.w - 20.0, inp_r.h),
                    FontStyle::SmallMono,
                    rule_focused,
                    1.0,
                );
                self.hit_regions.push(HitRegion {
                    rect: inp_r,
                    action: UiAction::FocusRuleInput,
                });
                self.text_input_rects.push(inp_r);

                let act_label = match self.rule_action_idx % 3 {
                    0 => "开启 EcoQoS",
                    1 => "优先级: 低于正常",
                    _ => "内存 ≥ 1024 MB",
                };
                let (act_btn, add_btn) = if add_bar_stacked {
                    let ab = Rect::new(add_bar.x + 14.0, add_bar.y + 50.0, 152.0, 30.0);
                    let db = Rect::new(ab.x + ab.w + 8.0, add_bar.y + 50.0, 74.0, 30.0);
                    (ab, db)
                } else {
                    let ab = Rect::new(inp_r.x + inp_r.w + 8.0, add_bar.y + 13.0, 152.0, 30.0);
                    let db = Rect::new(ab.x + ab.w + 8.0, add_bar.y + 13.0, 74.0, 30.0);
                    (ab, db)
                };
                self.draw_outline_btn(act_btn, act_label, false, false, UiAction::CycleRuleAction);
                self.draw_outline_btn(add_btn, "+ 添加", false, false, UiAction::AddRule);

                self.painter.draw_line(
                    px,
                    y + add_bar_h + 0.5,
                    px + pw,
                    y + add_bar_h + 0.5,
                    1.0,
                    t.border,
                );

                let mut ry = y + add_bar_h;
                if self.rules.is_empty() {
                    self.painter.draw_text(
                        "暂无自动规则 · 添加后将在每次采样时轻量评估",
                        Rect::new(px, ry, pw, 46.0),
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_3,
                    );
                    ry += 46.0;
                } else {
                    let rules = std::mem::take(&mut self.rules);
                    let rows_y = ry;
                    let first = ((body.y - rows_y) / 46.0).floor().max(0.0) as usize;
                    let count = (body.h / 46.0).ceil().max(0.0) as usize + 2;
                    for (idx, rule) in rules.iter().enumerate().skip(first).take(count) {
                        ry = rows_y + idx as f32 * 46.0;
                        if ry + 46.0 >= body.y && ry <= body.y + body.h {
                            if idx > 0 {
                                self.painter.draw_line(
                                    px,
                                    ry + 0.5,
                                    px + pw,
                                    ry + 0.5,
                                    1.0,
                                    t.border,
                                );
                            }
                            self.painter.draw_text(
                                &rule.process_pattern,
                                Rect::new(px + 16.0, ry, 180.0, 46.0),
                                FontStyle::Mono,
                                TextAlign::Left,
                                t.text_1,
                            );
                            rule.action.write_label(&mut label_buf);
                            self.painter.draw_text(
                                &label_buf,
                                Rect::new(px + 200.0, ry, pw - 310.0, 46.0),
                                FontStyle::Small,
                                TextAlign::Left,
                                t.text_2,
                            );
                            self.draw_pill_switch(
                                Rect::new(px + pw - 92.0, ry + 14.0, 32.0, 18.0),
                                rule.enabled,
                                UiAction::ToggleRule(idx),
                            );
                            let del_r = Rect::new(px + pw - 52.0, ry, 36.0, 46.0);
                            self.painter.draw_text(
                                "删除",
                                del_r,
                                FontStyle::Small,
                                TextAlign::Right,
                                t.danger,
                            );
                            self.hit_regions.push(HitRegion {
                                rect: del_r,
                                action: UiAction::DeleteRule(idx),
                            });
                        }
                    }
                    ry = rows_y + rules.len() as f32 * 46.0;
                    self.rules = rules;
                }
                y = ry + 18.0;

                self.painter.draw_text(
                    "资源与内存泄漏检测",
                    Rect::new(px, y, pw, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                y += 22.0;

                let ignored_rows_h = if self.leak_ignored_processes.is_empty() {
                    44.0
                } else {
                    self.leak_ignored_processes.len() as f32 * 42.0
                };
                let leak_card_h = 58.0 + 42.0 + ignored_rows_h;
                let leak_card = Rect::new(px, y, pw, leak_card_h);
                self.painter.fill_rounded_rect(leak_card, 10.0, t.panel);
                self.painter
                    .stroke_rounded_rect(leak_card, 10.0, 1.0, t.border);

                self.draw_setting_row_switch(
                    Rect::new(px, y, pw, 58.0),
                    "开启资源泄漏检测",
                    "持续监测内存、句柄单调增长与子进程异常堆积，并在进程页提示",
                    self.leak_detection_enabled,
                    UiAction::ToggleLeakDetection,
                );
                let mut ly = y + 58.0;
                self.painter
                    .draw_line(px, ly + 0.5, px + pw, ly + 0.5, 1.0, t.border);

                self.painter.draw_text(
                    "已忽略程序列表",
                    Rect::new(px + 16.0, ly, pw - 130.0, 42.0),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_1,
                );
                if !self.leak_ignored_processes.is_empty() {
                    let restore_all_r = Rect::new(px + pw - 96.0, ly + 8.0, 80.0, 26.0);
                    self.draw_outline_btn(
                        restore_all_r,
                        "全部恢复",
                        false,
                        false,
                        UiAction::RestoreAllLeakIgnored,
                    );
                }
                ly += 42.0;
                self.painter
                    .draw_line(px, ly + 0.5, px + pw, ly + 0.5, 1.0, t.border);

                if self.leak_ignored_processes.is_empty() {
                    self.painter.draw_text(
                        "暂无已忽略程序 · 可在异常进程详情页点击「忽略此程序」",
                        Rect::new(px, ly, pw, 44.0),
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_3,
                    );
                    ly += 44.0;
                } else {
                    let ignored = std::mem::take(&mut self.leak_ignored_processes);
                    for (idx, proc_name) in ignored.iter().enumerate() {
                        if idx > 0 {
                            self.painter
                                .draw_line(px, ly + 0.5, px + pw, ly + 0.5, 1.0, t.border);
                        }
                        self.painter.draw_text(
                            proc_name,
                            Rect::new(px + 16.0, ly, pw - 120.0, 42.0),
                            FontStyle::Mono,
                            TextAlign::Left,
                            t.text_1,
                        );
                        let restore_r = Rect::new(px + pw - 78.0, ly + 8.0, 62.0, 26.0);
                        self.draw_outline_btn(
                            restore_r,
                            "恢复",
                            false,
                            false,
                            UiAction::RestoreLeakIgnored(idx),
                        );
                        ly += 42.0;
                    }
                    self.leak_ignored_processes = ignored;
                }
                y = ly;
            }
        }
        self.list_scroll.content_h = (y + 24.0) - (scroll_body.y - self.list_scroll.offset);
        self.clamp_list_scroll(scroll_body.h, self.list_scroll.content_h);
        drop(_clip);
        self.clip_regions_since(hit_start, dbl_start, rclick_start, scroll_body);
        self.label_buf = label_buf;
    }

    pub fn current_rule_action(&self) -> RuleAction {
        match self.rule_action_idx % 3 {
            0 => RuleAction::EcoQoS(true),
            1 => RuleAction::Priority(PriorityClass::BelowNormal),
            _ => RuleAction::MemoryAlertMb(1024),
        }
    }

    pub(crate) fn setting_seg_is_stacked(row_w: f32, seg_w: f32, min_text_w: f32) -> bool {
        row_w - 32.0 - seg_w - 16.0 < min_text_w
    }

    pub(crate) fn setting_seg_row_h(row_w: f32, seg_w: f32, min_text_w: f32) -> f32 {
        if Self::setting_seg_is_stacked(row_w, seg_w, min_text_w) {
            88.0
        } else {
            58.0
        }
    }

    pub(crate) fn accent_pills_row_h(row_w: f32) -> f32 {
        let avail = (row_w - 32.0).max(120.0);
        let widths = [64.0_f32, 64.0, 64.0, 64.0, 64.0, 76.0, 76.0];
        let mut rows = 1usize;
        let mut x = 0.0_f32;
        for w in widths {
            if x > 0.0 && x + w > avail {
                rows += 1;
                x = 0.0;
            }
            x += w + 6.0;
        }
        54.0 + rows as f32 * 34.0
    }

    pub(crate) fn draw_accent_pills_row(&mut self, row: Rect) {
        let t = self.theme;
        self.painter.draw_text(
            "主题强调色",
            Rect::new(row.x + 16.0, row.y + 10.0, row.w - 32.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            "选择预设强调色或自定义颜色",
            Rect::new(row.x + 16.0, row.y + 30.0, row.w - 32.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );

        let custom_dot = if let Some(hex) = self.custom_accent_hex {
            D2D1_COLOR_F {
                r: ((hex >> 16) & 0xFF) as f32 / 255.0,
                g: ((hex >> 8) & 0xFF) as f32 / 255.0,
                b: (hex & 0xFF) as f32 / 255.0,
                a: 1.0,
            }
        } else {
            D2D1_COLOR_F {
                r: 0.23,
                g: 0.51,
                b: 0.96,
                a: 1.0,
            }
        };
        let pills = [
            ("黑白", AccentColor::Mono, 0u8, 64.0_f32, t.ink),
            (
                "多色",
                AccentColor::Multi,
                4,
                64.0,
                D2D1_COLOR_F {
                    r: 0.23,
                    g: 0.41,
                    b: 0.60,
                    a: 1.0,
                },
            ),
            (
                "钢蓝",
                AccentColor::Cobalt,
                1,
                64.0,
                D2D1_COLOR_F {
                    r: 0.15,
                    g: 0.39,
                    b: 0.92,
                    a: 1.0,
                },
            ),
            (
                "翠绿",
                AccentColor::Emerald,
                2,
                64.0,
                D2D1_COLOR_F {
                    r: 0.02,
                    g: 0.59,
                    b: 0.41,
                    a: 1.0,
                },
            ),
            (
                "琥珀",
                AccentColor::Orange,
                3,
                64.0,
                D2D1_COLOR_F {
                    r: 0.85,
                    g: 0.47,
                    b: 0.02,
                    a: 1.0,
                },
            ),
            (
                "紫罗兰",
                AccentColor::Violet,
                5,
                76.0,
                D2D1_COLOR_F {
                    r: 0.49,
                    g: 0.23,
                    b: 0.93,
                    a: 1.0,
                },
            ),
            ("自定义", AccentColor::Custom, 6, 76.0, custom_dot),
        ];

        let max_x = row.x + row.w - 16.0;
        let mut px = row.x + 16.0;
        let mut py = row.y + 52.0;
        for (lbl, variant, code, pw, dot_col) in pills {
            if px > row.x + 16.0 && px + pw > max_x {
                px = row.x + 16.0;
                py += 34.0;
            }
            let pr = Rect::new(px, py, pw, 28.0);
            let active = self.accent_color == variant;
            let hovered =
                !self.any_overlay_open() && pr.contains(self.hover_pos.0, self.hover_pos.1);

            if active {
                self.painter.fill_rounded_rect(pr, 14.0, t.accent_soft);
                self.painter.stroke_rounded_rect(pr, 14.0, 1.5, t.accent);
            } else {
                self.painter
                    .fill_rounded_rect(pr, 14.0, if hovered { t.hover } else { t.subtle });
                self.painter.stroke_rounded_rect(
                    pr,
                    14.0,
                    1.0,
                    if hovered { t.border_strong } else { t.border },
                );
            }

            let dot_cx = pr.x + 13.0;
            let dot_cy = pr.y + 14.0;
            if variant == AccentColor::Multi {
                let c1 = D2D1_COLOR_F {
                    r: 0.23,
                    g: 0.41,
                    b: 0.60,
                    a: 1.0,
                };
                let c2 = D2D1_COLOR_F {
                    r: 0.42,
                    g: 0.36,
                    b: 0.58,
                    a: 1.0,
                };
                let c3 = D2D1_COLOR_F {
                    r: 0.18,
                    g: 0.48,
                    b: 0.41,
                    a: 1.0,
                };
                let c4 = D2D1_COLOR_F {
                    r: 0.70,
                    g: 0.42,
                    b: 0.22,
                    a: 1.0,
                };
                self.painter
                    .fill_circle(dot_cx - 2.3, dot_cy - 2.3, 2.2, c1);
                self.painter
                    .fill_circle(dot_cx + 2.3, dot_cy - 2.3, 2.2, c2);
                self.painter
                    .fill_circle(dot_cx - 2.3, dot_cy + 2.3, 2.2, c3);
                self.painter
                    .fill_circle(dot_cx + 2.3, dot_cy + 2.3, 2.2, c4);
            } else {
                self.painter.fill_circle(dot_cx, dot_cy, 4.8, dot_col);
                if variant == AccentColor::Mono {
                    self.painter
                        .fill_circle(dot_cx + 1.5, dot_cy, 2.2, t.ink_inv);
                }
            }

            self.painter.draw_text(
                lbl,
                Rect::new(pr.x + 22.0, pr.y, pr.w - 28.0, pr.h),
                if active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Small
                },
                TextAlign::Left,
                if active { t.text_1 } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: pr,
                action: UiAction::SetAccentColor(code),
            });
            px += pw + 6.0;
        }
    }

    pub(crate) fn draw_setting_row_seg(
        &mut self,
        row: Rect,
        title: &str,
        desc: &str,
        options: &[(&str, bool, UiAction)],
        seg_w: f32,
    ) {
        let t = self.theme;
        let stacked = row.h > 60.0;
        let text_w = if stacked {
            row.w - 32.0
        } else {
            row.w - seg_w - 48.0
        };
        self.painter.draw_text(
            title,
            Rect::new(row.x + 16.0, row.y + 10.0, text_w, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            desc,
            Rect::new(row.x + 16.0, row.y + 30.0, text_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );

        let seg_r = if stacked {
            Rect::new(row.x + 16.0, row.y + 52.0, seg_w.min(row.w - 32.0), 26.0)
        } else {
            Rect::new(row.x + row.w - 16.0 - seg_w, row.y + 16.0, seg_w, 26.0)
        };
        self.painter.fill_rounded_rect(seg_r, 7.0, t.track);
        let btn_w = (seg_r.w - 4.0) / options.len().max(1) as f32;
        for (i, (lbl, active, action)) in options.iter().enumerate() {
            let br = Rect::new(seg_r.x + 2.0 + i as f32 * btn_w, seg_r.y + 2.0, btn_w, 22.0);
            if *active {
                self.painter.fill_rounded_rect(br, 5.0, t.surface);
            }
            self.painter.draw_text(
                lbl,
                br,
                FontStyle::Small,
                TextAlign::Center,
                if *active { t.text_1 } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: br,
                action: action.clone(),
            });
        }
    }

    pub(crate) fn draw_setting_row_switch(
        &mut self,
        row: Rect,
        title: &str,
        desc: &str,
        on: bool,
        action: UiAction,
    ) {
        let t = self.theme;
        self.painter.draw_text(
            title,
            Rect::new(row.x + 16.0, row.y + 10.0, row.w - 80.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            desc,
            Rect::new(row.x + 16.0, row.y + 30.0, row.w - 80.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.draw_pill_switch(
            Rect::new(row.x + row.w - 48.0, row.y + 20.0, 32.0, 18.0),
            on,
            action,
        );
    }
}
