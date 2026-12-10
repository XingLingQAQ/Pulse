//! Settings pages, grouped by everyday tasks with conditional child controls.

use crate::painter::{FontStyle, Rect, TextAlign};
use crate::theme::{AccentColor, ThemeMode};
use crate::*;
use velt_core::{CloseBehavior, PriorityClass, RuleAction, TrayIconStyle};
use velt_state::AppState;

pub(crate) const SETTINGS_CATEGORIES: [&str; 5] =
    ["常规", "外观", "浮窗与托盘", "监控与资源", "系统与更新"];
const ROW_GAP: f32 = 4.0;
const GROUP_GAP: f32 = 24.0;
const CHILD_INDENT: f32 = 16.0;

impl VeltUi {
    #[inline(never)]
    pub(crate) fn draw_settings_tab(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let body = self.draw_page_header(r, "设置", "按你的习惯调整 Velt", "更改自动保存");
        let pw = (body.w - 48.0).clamp(260.0, 820.0);
        let px = (body.x + (body.w - pw) * 0.5).floor();
        let active = self.settings_category.min(SETTINGS_CATEGORIES.len() - 1);
        let tab_w = (pw / SETTINGS_CATEGORIES.len() as f32).floor();
        let ay = body.y + 4.0;
        self.settings_anchor_target = px + active as f32 * tab_w;
        let indicator_x = *self
            .settings_anchor_x
            .get_or_insert(self.settings_anchor_target);
        for (idx, label) in SETTINGS_CATEGORIES.iter().enumerate() {
            let tab = Rect::new(px + idx as f32 * tab_w, ay, tab_w, 32.0);
            if !self.any_overlay_open() && tab.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(tab, 6.0, &t.hover);
            }
            self.painter.draw_text(
                label,
                tab,
                FontStyle::BodyMedium,
                TextAlign::Center,
                &if idx == active { t.text_1 } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: tab,
                action: UiAction::JumpSettingsSection(idx),
            });
        }
        self.painter.fill_rounded_rect(
            Rect::new(
                indicator_x.round() + (tab_w - 24.0) * 0.5,
                ay + 34.0,
                24.0,
                3.0,
            ),
            1.5,
            &t.accent,
        );
        let viewport = Rect::new(body.x, body.y + 48.0, body.w, (body.h - 48.0).max(1.0));
        self.list_scroll.viewport = viewport;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let input_start = self.text_input_rects.len();
        let reveal_rules = std::mem::take(&mut self.settings_reveal_rules) && active == 3;
        let clip = self.painter.push_clip(viewport);
        for pass in 0..2 {
            let offset = self.list_scroll.offset;
            let mut page = Rect::new(px, viewport.y + 16.0 - offset, pw, 0.0);
            self.painter.fill_rect(viewport, &t.surface);
            match active {
                0 => self.draw_general_settings(&mut page),
                1 => self.draw_appearance_settings(&mut page),
                2 => self.draw_pill_settings(&mut page),
                3 => self.draw_monitoring_settings(&mut page),
                _ => self.draw_system_settings(&mut page, state),
            }
            self.list_scroll.content_h = page.y + 24.0 - (viewport.y - offset);
            if reveal_rules
                && pass == 0
                && let Some(input) = self.hit_regions[hit_start..]
                    .iter()
                    .find(|hit| hit.action == UiAction::FocusRuleInput)
            {
                self.list_scroll.offset = (offset + input.rect.y - viewport.y - 28.0)
                    .clamp(0.0, self.list_scroll.max_scroll());
                self.list_scroll.target = self.list_scroll.offset;
            }
            self.clamp_list_scroll(viewport.h, self.list_scroll.content_h);
            if pass == 1 || (self.list_scroll.offset - offset).abs() < 0.5 {
                break;
            }
            // Reflow once when a collapsed group or rule shortcut changes the scroll position.
            self.hit_regions.truncate(hit_start);
            self.dbl_regions.truncate(dbl_start);
            self.rclick_regions.truncate(rclick_start);
            self.text_input_rects.truncate(input_start);
        }
        drop(clip);
        self.clip_regions_since(hit_start, dbl_start, rclick_start, viewport);
    }

    fn settings_heading(&self, page: &mut Rect, title: &str) {
        self.painter.draw_text(
            title,
            Rect::new(page.x, page.y, page.w, 24.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &self.theme.text_1,
        );
        page.y += 32.0;
    }

    fn settings_card(&self, page: &mut Rect, height: f32) -> Rect {
        let row = Rect::new(page.x, page.y, page.w, height);
        widgets::draw_card_frame(&self.painter, row, 8.0, self.theme.panel, self.theme.border);
        page.y += height + ROW_GAP;
        row
    }

    fn settings_switch(
        &mut self,
        page: &mut Rect,
        title: &str,
        desc: &str,
        on: bool,
        action: UiAction,
    ) {
        let row = self.settings_card(page, 58.0);
        self.draw_setting_row_switch(row, title, desc, on, action);
    }

    #[inline(never)]
    fn draw_autostart_setting(&mut self, page: &mut Rect, elevated: bool) {
        let (title, desc, state, action) = if elevated {
            (
                "以管理员身份开机自启",
                "替代普通自启；登录后不再询问管理员权限",
                &self.elevated_autostart,
                UiAction::ToggleElevatedAutostart,
            )
        } else {
            (
                "开机自启动",
                "登录 Windows 后以普通权限启动",
                &self.launch_at_startup,
                UiAction::ToggleLaunchAtStartup,
            )
        };
        let (status, desc) = match state {
            AutostartState::Enabled => ("已开启", desc),
            AutostartState::Disabled => ("已关闭", desc),
            AutostartState::Unknown(detail) => (
                "状态未知",
                if detail.is_empty() {
                    "请重新打开设置后重试"
                } else {
                    detail.as_str()
                },
            ),
            AutostartState::Foreign => ("冲突", "另一位置或账户正在使用此启动项，请先在那里关闭"),
            AutostartState::InvalidConfiguration => (
                "修复",
                if self.is_elevated {
                    "启动设置异常，点击修复后重新开启"
                } else {
                    "启动设置异常，请以管理员身份重启后修复"
                },
            ),
        };
        let known = matches!(state, AutostartState::Enabled | AutostartState::Disabled);
        let enabled = matches!(state, AutostartState::Enabled);
        let repairable = matches!(state, AutostartState::InvalidConfiguration);
        let row = self.settings_card(page, 58.0);
        self.painter.draw_text(
            title,
            Rect::new(row.x + 16.0, row.y + 10.0, row.w - 156.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &self.theme.text_1,
        );
        self.painter.draw_text(
            desc,
            Rect::new(row.x + 16.0, row.y + 30.0, row.w - 32.0, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            &self.theme.text_2,
        );
        let label = Rect::new(
            row.x + row.w - if known { 126.0 } else { 96.0 },
            row.y + 8.0,
            80.0,
            22.0,
        );
        self.painter.draw_text(
            status,
            label,
            FontStyle::Small,
            TextAlign::Right,
            &if repairable {
                self.theme.accent
            } else {
                self.theme.text_2
            },
        );
        if known {
            self.draw_pill_switch(
                Rect::new(row.x + row.w - 48.0, row.y + 10.0, 32.0, 18.0),
                enabled,
                action,
            );
        } else if repairable {
            self.hit_regions.push(HitRegion {
                rect: label,
                action,
            });
        }
    }

    fn settings_segment(
        &mut self,
        page: &mut Rect,
        title: &str,
        desc: &str,
        options: &[(&str, bool, UiAction)],
        width: f32,
    ) {
        let row = self.settings_card(page, Self::setting_seg_row_h(page.w, width, 240.0));
        self.draw_setting_row_seg(row, title, desc, options, width);
    }

    fn settings_button(
        &mut self,
        page: &mut Rect,
        title: &str,
        desc: &str,
        label: &str,
        action: UiAction,
    ) {
        let row = self.settings_card(page, Self::setting_seg_row_h(page.w, 128.0, 240.0));
        let stacked = row.h > 60.0;
        let text_w = if stacked { row.w - 32.0 } else { row.w - 176.0 };
        self.painter.draw_text(
            title,
            Rect::new(row.x + 16.0, row.y + 10.0, text_w, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &self.theme.text_1,
        );
        self.painter.draw_text(
            desc,
            Rect::new(row.x + 16.0, row.y + 30.0, text_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &self.theme.text_2,
        );
        let button = if stacked {
            Rect::new(row.x + 16.0, row.y + 50.0, 128.0, 28.0)
        } else {
            Rect::new(row.x + row.w - 144.0, row.y + 15.0, 128.0, 28.0)
        };
        self.draw_outline_btn(button, label, false, false, action);
    }

    #[inline(never)]
    fn draw_general_settings(&mut self, page: &mut Rect) {
        self.settings_heading(page, "窗口与启动");
        let tab = match self.default_tab {
            1 => "性能",
            2 => "启动应用",
            3 => "用户",
            4 => "服务",
            5 => "占用与端口",
            6 => "内存清理",
            7 => "设置",
            _ => "进程",
        };
        self.settings_button(
            page,
            "启动页面",
            "打开 Velt 时首先显示的页面",
            tab,
            UiAction::CycleDefaultTab,
        );
        self.settings_segment(
            page,
            "关闭窗口时",
            "选择留在托盘继续监控，或退出应用",
            &[
                (
                    "询问",
                    self.close_behavior == CloseBehavior::Ask,
                    UiAction::SetCloseBehavior(CloseBehavior::Ask),
                ),
                (
                    "留在托盘",
                    self.close_behavior == CloseBehavior::MinimizeToTray,
                    UiAction::SetCloseBehavior(CloseBehavior::MinimizeToTray),
                ),
                (
                    "退出",
                    self.close_behavior == CloseBehavior::Exit,
                    UiAction::SetCloseBehavior(CloseBehavior::Exit),
                ),
            ],
            222.0,
        );
        self.settings_switch(
            page,
            "按 Esc 键关闭窗口",
            "与关闭按钮相同；优先关闭弹窗和面板",
            self.esc_closes_window,
            UiAction::ToggleEscClosesWindow,
        );
        self.settings_switch(
            page,
            "窗口置顶",
            "将主窗口保持在其他窗口上方",
            self.always_on_top,
            UiAction::ToggleAlwaysOnTop,
        );
        self.settings_switch(
            page,
            "隐藏到托盘时释放内存",
            "减少 Velt 在后台的内存占用",
            self.trim_on_tray_hide,
            UiAction::ToggleTrimOnTrayHide,
        );
        page.y += GROUP_GAP;
        self.settings_heading(page, "快捷键");
        self.draw_memory_hotkey_setting(page);
        page.y += GROUP_GAP;
        self.settings_heading(page, "登录后启动");
        self.draw_autostart_setting(page, false);
    }

    #[inline(never)]
    fn draw_memory_hotkey_setting(&mut self, page: &mut Rect) {
        let mut text = std::mem::take(&mut self.fmt_buf);
        text.clear();
        if self.hotkey_recording {
            text.push_str("请按组合键");
        } else if let Some(hotkey) = self.memory_clean_hotkey {
            let _ = write!(text, "{hotkey}");
        } else {
            text.push_str("点击设置");
        }
        let row = self.settings_card(page, 114.0);
        self.painter.draw_text(
            "内存清理全局快捷键",
            Rect::new(row.x + 16.0, row.y + 10.0, row.w - 32.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &self.theme.text_1,
        );
        let desc = self.hotkey_error.unwrap_or(if self.hotkey_recording {
            "按 Esc 取消；支持字母、数字和 F1–F12"
        } else {
            "在后台也可清理，使用内存清理页勾选的项目"
        });
        self.painter.draw_text(
            desc,
            Rect::new(row.x + 16.0, row.y + 32.0, row.w - 32.0, 28.0),
            FontStyle::Small,
            TextAlign::Left,
            &self.theme.text_2,
        );
        let button_w = (row.w - 120.0).min(240.0);
        self.draw_outline_btn(
            Rect::new(row.x + 16.0, row.y + 72.0, button_w, 28.0),
            &text,
            self.hotkey_recording,
            false,
            UiAction::RecordMemoryHotkey,
        );
        self.draw_outline_btn(
            Rect::new(row.x + 28.0 + button_w, row.y + 72.0, 64.0, 28.0),
            "清除",
            false,
            false,
            UiAction::ClearMemoryHotkey,
        );
        self.fmt_buf = text;
    }

    #[inline(never)]
    fn draw_appearance_settings(&mut self, page: &mut Rect) {
        self.settings_heading(page, "主题与文字");
        self.settings_segment(
            page,
            "主题",
            "选择浅色或深色外观",
            &[
                (
                    "浅色",
                    self.theme.mode == ThemeMode::Light,
                    UiAction::SetThemeDark(false),
                ),
                (
                    "深色",
                    self.theme.mode == ThemeMode::Dark,
                    UiAction::SetThemeDark(true),
                ),
            ],
            152.0,
        );
        let row = self.settings_card(page, Self::accent_pills_row_h(page.w));
        self.draw_accent_pills_row(row);
        if self.accent_color == AccentColor::Custom {
            let mut child = Rect::new(page.x + CHILD_INDENT, page.y, page.w - CHILD_INDENT, 0.0);
            self.draw_custom_accent_setting(&mut child);
            page.y = child.y;
        }
        self.settings_segment(
            page,
            "文字大小",
            "调整界面文字的显示大小",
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
        page.y += GROUP_GAP;
        self.settings_heading(page, "列表与数值");
        self.settings_segment(
            page,
            "列表密度",
            "调整列表行之间的留白",
            &[
                ("紧凑", self.row_density == 0, UiAction::SetRowDensity(0)),
                ("标准", self.row_density == 1, UiAction::SetRowDensity(1)),
                ("宽松", self.row_density == 2, UiAction::SetRowDensity(2)),
            ],
            192.0,
        );
        self.settings_switch(
            page,
            "悬停时暂停排序",
            "鼠标停留在进程列表时，保持行的位置不变",
            self.hover_pause_sort,
            UiAction::ToggleHoverPauseSort,
        );
        self.settings_button(
            page,
            "进程列表显示列",
            "选择要显示的资源用量和进程信息",
            "选择显示列",
            UiAction::OpenColPicker,
        );
        self.settings_segment(
            page,
            "容量与速率单位",
            "用于内存、存储空间、网速和图表",
            &[
                (
                    "传统 KB",
                    self.byte_unit == ByteUnit::Legacy,
                    UiAction::SetByteUnit(ByteUnit::Legacy),
                ),
                (
                    "二进制 KiB",
                    self.byte_unit == ByteUnit::BinaryIec,
                    UiAction::SetByteUnit(ByteUnit::BinaryIec),
                ),
                (
                    "十进制 kB",
                    self.byte_unit == ByteUnit::DecimalSi,
                    UiAction::SetByteUnit(ByteUnit::DecimalSi),
                ),
            ],
            264.0,
        );
    }

    #[inline(never)]
    fn draw_custom_accent_setting(&mut self, page: &mut Rect) {
        let t = self.theme;
        let row = self.settings_card(page, Self::setting_seg_row_h(page.w, 178.0, 240.0));
        let stacked = row.h > 60.0;
        let text_w = if stacked { row.w - 32.0 } else { row.w - 226.0 };
        self.painter.draw_text(
            "自定义颜色",
            Rect::new(row.x + 16.0, row.y + 10.0, text_w, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        self.painter.draw_text(
            "输入颜色代码，例如 #3B82F6",
            Rect::new(row.x + 16.0, row.y + 30.0, text_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_2,
        );
        let x = if stacked {
            row.x + 16.0
        } else {
            row.x + row.w - 194.0
        };
        let y = row.y + if stacked { 50.0 } else { 15.0 };
        let input = Rect::new(x, y, 110.0, 28.0);
        let focused = self.is_input_focused(FocusedInput::CustomAccent);
        self.painter.fill_rounded_rect(input, 6.0, &t.surface);
        self.painter.stroke_rounded_rect(
            input,
            6.0,
            1.0,
            &if focused { t.accent } else { t.border },
        );
        self.draw_text_with_caret(
            &self.custom_accent_input,
            "#2563EB",
            Rect::new(input.x + 8.0, input.y, input.w - 16.0, input.h),
            FontStyle::SmallMono,
            focused,
            1.0,
        );
        self.hit_regions.push(HitRegion {
            rect: input,
            action: UiAction::FocusCustomAccentInput,
        });
        self.text_input_rects.push(input);
        self.draw_outline_btn(
            Rect::new(x + 118.0, y, 60.0, 28.0),
            "应用",
            false,
            false,
            UiAction::ApplyCustomAccent,
        );
    }

    #[inline(never)]
    fn draw_pill_settings(&mut self, page: &mut Rect) {
        self.settings_heading(page, "桌面浮窗");
        self.settings_switch(
            page,
            "显示浮窗",
            "随时查看资源用量，双击可打开主窗口",
            self.floating_pill_enabled,
            UiAction::ToggleFloatingPill,
        );
        if self.floating_pill_enabled {
            let mut child = Rect::new(page.x + CHILD_INDENT, page.y, page.w - CHILD_INDENT, 0.0);
            self.settings_segment(
                &mut child,
                "显示样式",
                "选择适合桌面的大小和布局",
                &[
                    (
                        "胶囊",
                        self.floating_pill_style == 0,
                        UiAction::SetFloatingPillStyle(0),
                    ),
                    (
                        "卡片",
                        self.floating_pill_style == 1,
                        UiAction::SetFloatingPillStyle(1),
                    ),
                    (
                        "窄条",
                        self.floating_pill_style == 2,
                        UiAction::SetFloatingPillStyle(2),
                    ),
                ],
                192.0,
            );
            self.settings_segment(
                &mut child,
                "显示内容",
                "点选需要显示的指标",
                &[
                    (
                        "CPU",
                        self.floating_pill_show_cpu,
                        UiAction::ToggleFloatingPillShowCpu,
                    ),
                    (
                        "内存",
                        self.floating_pill_show_mem,
                        UiAction::ToggleFloatingPillShowMem,
                    ),
                    (
                        "网速",
                        self.floating_pill_show_net,
                        UiAction::ToggleFloatingPillShowNet,
                    ),
                    (
                        "GPU",
                        self.floating_pill_show_gpu,
                        UiAction::ToggleFloatingPillShowGpu,
                    ),
                    (
                        "进度条",
                        self.floating_pill_show_bars,
                        UiAction::ToggleFloatingPillShowBars,
                    ),
                ],
                270.0,
            );
            self.settings_segment(
                &mut child,
                "不透明度",
                "降低后可透过浮窗看到下方内容",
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
            self.settings_switch(
                &mut child,
                "全屏时隐藏",
                "游戏或视频全屏时暂时隐藏浮窗",
                self.floating_pill_auto_hide_fullscreen,
                UiAction::ToggleFloatingPillAutoHide,
            );
            self.settings_switch(
                &mut child,
                "固定到任务栏",
                "使用任务栏空位，无可用空间时暂时隐藏",
                self.dock_to_taskbar,
                UiAction::ToggleDockToTaskbar,
            );
            if self.dock_to_taskbar {
                let mut dock =
                    Rect::new(child.x + CHILD_INDENT, child.y, child.w - CHILD_INDENT, 0.0);
                self.settings_segment(
                    &mut dock,
                    "停靠位置",
                    "优先靠所选侧，空间不足时自动避开系统控件",
                    &[
                        (
                            "左侧",
                            self.pill_taskbar_side == 0,
                            UiAction::SetPillTaskbarSide(0),
                        ),
                        (
                            "右侧",
                            self.pill_taskbar_side == 1,
                            UiAction::SetPillTaskbarSide(1),
                        ),
                    ],
                    152.0,
                );
                child.y = dock.y;
            } else {
                self.settings_switch(
                    &mut child,
                    "鼠标穿透",
                    "点击直接传给下方窗口；可在这里关闭",
                    self.pill_click_through,
                    UiAction::TogglePillClickThrough,
                );
                if !self.pill_click_through {
                    self.settings_switch(
                        &mut child,
                        "锁定位置",
                        "防止拖动时误移浮窗",
                        self.floating_pill_locked,
                        UiAction::ToggleFloatingPillLocked,
                    );
                    if !self.floating_pill_locked {
                        self.settings_switch(
                            &mut child,
                            "贴边吸附",
                            "拖到屏幕边缘时自动对齐",
                            self.floating_pill_snap_edge,
                            UiAction::ToggleFloatingPillSnapEdge,
                        );
                    }
                }
            }
            page.y = child.y;
        }
        page.y += GROUP_GAP;
        self.settings_heading(page, "系统托盘");
        self.settings_segment(
            page,
            "托盘图标",
            "在托盘查看 CPU 用量，高负载时以颜色提示",
            &[
                (
                    "应用图标",
                    self.tray_icon_style == TrayIconStyle::AppIcon,
                    UiAction::SetTrayIconStyle(TrayIconStyle::AppIcon),
                ),
                (
                    "实时走势",
                    self.tray_icon_style == TrayIconStyle::Sparkline,
                    UiAction::SetTrayIconStyle(TrayIconStyle::Sparkline),
                ),
                (
                    "占比柱",
                    self.tray_icon_style == TrayIconStyle::Bar,
                    UiAction::SetTrayIconStyle(TrayIconStyle::Bar),
                ),
                (
                    "数字",
                    self.tray_icon_style == TrayIconStyle::Number,
                    UiAction::SetTrayIconStyle(TrayIconStyle::Number),
                ),
            ],
            288.0,
        );
    }

    #[inline(never)]
    fn draw_monitoring_settings(&mut self, page: &mut Rect) {
        self.settings_heading(page, "监控");
        self.settings_segment(
            page,
            "刷新间隔",
            "间隔越长，资源占用越低",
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
            192.0,
        );
        self.settings_switch(
            page,
            "CPU 用量考虑频率变化",
            "计算时计入处理器睿频和降频的影响",
            self.cpu_use_utility,
            UiAction::ToggleCpuUseUtility,
        );
        self.settings_switch(
            page,
            "资源异常提醒",
            "提醒持续高占用、资源增长或无响应，不自动结束进程",
            self.leak_detection_enabled,
            UiAction::ToggleLeakDetection,
        );
        if self.leak_detection_enabled {
            let mut child = Rect::new(page.x + CHILD_INDENT, page.y, page.w - CHILD_INDENT, 0.0);
            self.draw_ignored_process_settings(&mut child);
            page.y = child.y;
        }
        page.y += GROUP_GAP;
        self.settings_heading(page, "应用资源占用");
        self.settings_switch(
            page,
            "硬件加速",
            "使用显卡绘制界面，不可用时自动改用处理器",
            self.painter.render_preference() != RenderPreference::Software,
            UiAction::ToggleHardwareAcceleration,
        );
        page.y += GROUP_GAP;
        self.settings_heading(page, "自动操作");
        self.settings_button(
            page,
            "自动内存清理",
            "设置清理范围、触发条件并查看清理记录",
            "打开内存清理",
            UiAction::SelectTab(ActiveTab::MemoryCleaner),
        );
        self.draw_rule_settings(page);
    }

    #[inline(never)]
    fn draw_system_settings(&mut self, page: &mut Rect, state: &AppState) {
        self.settings_heading(page, "版本与更新");
        self.draw_update_setting(page);
        self.settings_switch(
            page,
            "启动时检查更新",
            "在后台检查，有新版本时提醒",
            self.auto_check_update,
            UiAction::ToggleAutoCheckUpdate,
        );
        self.settings_switch(
            page,
            "自动安装更新",
            "检查到新版本后自动下载并重启 Velt",
            self.auto_update,
            UiAction::ToggleAutoUpdate,
        );
        let row = self.settings_card(page, 58.0);
        let mut label = std::mem::take(&mut self.label_buf);
        let memory = state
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
        let arch = if cfg!(target_arch = "aarch64") {
            "ARM64"
        } else {
            "x64"
        };
        self.painter.draw_text(
            "关于 Velt",
            Rect::new(row.x + 16.0, row.y + 10.0, row.w - 32.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &self.theme.text_1,
        );
        self.painter.draw_text(
            format_text(
                &mut label,
                format_args!(
                    "v{} · {arch} · 内存占用 {memory}",
                    env!("CARGO_PKG_VERSION")
                ),
            ),
            Rect::new(row.x + 16.0, row.y + 30.0, row.w - 32.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &self.theme.text_2,
        );
        self.label_buf = label;
        page.y += GROUP_GAP;
        self.settings_heading(page, "系统集成");
        self.draw_autostart_setting(page, true);
        if self.is_elevated && self.elevated_autostart != AutostartState::Foreign {
            self.settings_button(
                page,
                "自启访问权限",
                "修复后，无需管理员权限也能查看自启状态",
                "修复权限",
                UiAction::RepairElevatedAutostartAccess,
            );
        }
        self.settings_switch(
            page,
            "设为默认任务管理器",
            "按 Ctrl+Shift+Esc 打开 Velt；关闭此项可恢复",
            self.ifeo_enabled,
            UiAction::ToggleIfeo,
        );
        if self.is_elevated {
            let row = self.settings_card(page, 58.0);
            self.painter.draw_text(
                "当前已获得管理员权限",
                Rect::new(row.x + 16.0, row.y, row.w - 32.0, row.h),
                FontStyle::Body,
                TextAlign::Left,
                &self.theme.text_2,
            );
        } else {
            self.settings_button(
                page,
                "管理员权限",
                "管理受保护进程或系统设置时可能需要",
                "以管理员身份重启",
                UiAction::RequestElevation,
            );
        }
    }

    #[inline(never)]
    fn draw_update_setting(&mut self, page: &mut Rect) {
        let t = self.theme;
        let (px, y, pw) = (page.x, page.y, page.w);
        let mut label_buf = std::mem::take(&mut self.label_buf);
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
        let upd_card_h = upd_r0_h;
        let upd_card = Rect::new(px, y, pw, upd_card_h);
        self.painter.fill_rounded_rect(upd_card, 8.0, &t.panel);
        self.painter
            .stroke_rounded_rect(upd_card, 8.0, 1.0, &t.border);

        let uy = y;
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
            &t.text_1,
        );
        self.painter.draw_text(
            upd_desc,
            Rect::new(upd_row.x + 16.0, upd_row.y + 30.0, upd_text_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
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
            UpdateStatus::Idle | UpdateStatus::UpToDate { .. } | UpdateStatus::Error(_) => 0,
        };
        match upd_btn_kind {
            1 => {
                let br = Rect::new(ubx, uby, 84.0, 28.0);
                self.painter.fill_rounded_rect(br, 7.0, &t.subtle);
                self.painter.stroke_rounded_rect(br, 7.0, 1.0, &t.border);
                self.painter.draw_text(
                    "检查中...",
                    br,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
            }
            2 => {
                let br = Rect::new(ubx, uby, 84.0, 28.0);
                self.painter.fill_rounded_rect(br, 7.0, &t.subtle);
                self.painter.stroke_rounded_rect(br, 7.0, 1.0, &t.border);
                self.painter.draw_text(
                    "下载中...",
                    br,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
            }
            3 => {
                let br = Rect::new(ubx, uby, 84.0, 28.0);
                self.painter.fill_rounded_rect(br, 7.0, &t.accent_soft);
                self.painter.draw_text(
                    "即将重启",
                    br,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.accent,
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

        page.y += upd_card_h + ROW_GAP;
        self.label_buf = label_buf;
    }

    #[inline(never)]
    fn draw_ignored_process_settings(&mut self, page: &mut Rect) {
        let t = self.theme;
        let ignored_h = if self.leak_ignored_processes.is_empty() {
            44.0
        } else {
            self.leak_ignored_processes.len() as f32 * 42.0
        };
        let row = self.settings_card(page, 42.0 + ignored_h);
        let (px, pw, mut ly) = (row.x, row.w, row.y);
        self.painter.draw_text(
            "不再提醒的程序",
            Rect::new(px + 16.0, ly, pw - 150.0, 42.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        if !self.leak_ignored_processes.is_empty() {
            let restore_all_r = Rect::new(px + pw - 116.0, ly + 8.0, 100.0, 26.0);
            self.draw_outline_btn(
                restore_all_r,
                "恢复全部提醒",
                false,
                false,
                UiAction::RestoreAllLeakIgnored,
            );
        }
        ly += 42.0;
        self.painter
            .draw_line(px, ly + 0.5, px + pw, ly + 0.5, 1.0, &t.border);

        if self.leak_ignored_processes.is_empty() {
            self.painter.draw_text(
                "暂无忽略项，可在进程详情中添加",
                Rect::new(px, ly, pw, 44.0),
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
        } else {
            let ignored = std::mem::take(&mut self.leak_ignored_processes);
            for (idx, proc_name) in ignored.iter().enumerate() {
                if idx > 0 {
                    self.painter
                        .draw_line(px, ly + 0.5, px + pw, ly + 0.5, 1.0, &t.border);
                }
                self.painter.draw_text(
                    proc_name,
                    Rect::new(px + 16.0, ly, pw - 120.0, 42.0),
                    FontStyle::Mono,
                    TextAlign::Left,
                    &t.text_1,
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
    }

    #[inline(never)]
    fn draw_rule_settings(&mut self, page: &mut Rect) {
        page.y += GROUP_GAP;
        self.settings_heading(page, "进程自动规则");
        let t = self.theme;
        let (px, mut y, pw) = (page.x, page.y, page.w);
        let body = self.list_scroll.viewport;
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let row_h = if pw < 540.0 { 66.0 } else { 46.0 };
        let rule_rows_h = (self.rules.len() as f32 * row_h).max(row_h);
        let add_bar_stacked = pw < 460.0;
        let memory_rule = self.rule_action_idx % 3 == 2;
        let base_bar_h = if add_bar_stacked { 92.0 } else { 56.0 };
        let add_bar_h = base_bar_h + if memory_rule { 44.0 } else { 0.0 };
        let card4_h = add_bar_h + rule_rows_h;
        let card4 = Rect::new(px, y, pw, card4_h);
        self.painter.fill_rounded_rect(card4, 8.0, &t.panel);
        self.painter.stroke_rounded_rect(card4, 8.0, 1.0, &t.border);

        let add_bar = Rect::new(px, y, pw, add_bar_h);
        let inp_r = if add_bar_stacked {
            Rect::new(add_bar.x + 14.0, add_bar.y + 12.0, pw - 28.0, 30.0)
        } else {
            Rect::new(add_bar.x + 14.0, add_bar.y + 13.0, pw - 270.0, 30.0)
        };
        let rule_focused = self.is_input_focused(FocusedInput::RuleInput);
        self.painter.fill_rounded_rect(inp_r, 7.0, &t.subtle);
        self.painter.stroke_rounded_rect(
            inp_r,
            7.0,
            1.0,
            &if rule_focused { t.ink } else { t.border },
        );
        self.draw_text_with_caret(
            &self.rule_input,
            "进程名，例如 notepad.exe",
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
            0 => "启用效率模式",
            1 => "优先级: 低于正常",
            _ => "内存告警",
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
        if memory_rule {
            let input = Rect::new(px + 112.0, y + base_bar_h, (pw - 126.0).min(160.0), 30.0);
            let focused = self.is_input_focused(FocusedInput::RuleMemory);
            self.painter.draw_text(
                "内存阈值 (MB)",
                Rect::new(px + 14.0, input.y, 94.0, 30.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_2,
            );
            self.painter.fill_rounded_rect(input, 7.0, &t.subtle);
            self.painter.stroke_rounded_rect(
                input,
                7.0,
                1.0,
                &if focused { t.ink } else { t.border },
            );
            self.draw_text_with_caret(
                &self.rule_memory_input,
                "例如 2048",
                Rect::new(input.x + 10.0, input.y, input.w - 20.0, input.h),
                FontStyle::SmallMono,
                focused,
                1.0,
            );
            self.hit_regions.push(HitRegion {
                rect: input,
                action: UiAction::FocusRuleMemory,
            });
            self.text_input_rects.push(input);
        }

        self.painter.draw_line(
            px,
            y + add_bar_h + 0.5,
            px + pw,
            y + add_bar_h + 0.5,
            1.0,
            &t.border,
        );

        let mut ry = y + add_bar_h;
        if self.rules.is_empty() {
            self.painter.draw_text(
                "暂无规则，添加后自动对匹配的程序生效",
                Rect::new(px, ry, pw, row_h),
                FontStyle::Small,
                TextAlign::Center,
                &t.text_3,
            );
            ry += row_h;
        } else {
            let rules = std::mem::take(&mut self.rules);
            let rows_y = ry;
            let first = ((body.y - rows_y) / row_h).floor().max(0.0) as usize;
            let count = (body.h / row_h).ceil().max(0.0) as usize + 2;
            for (idx, rule) in rules.iter().enumerate().skip(first).take(count) {
                ry = rows_y + idx as f32 * row_h;
                if ry + row_h >= body.y && ry <= body.y + body.h {
                    if idx > 0 {
                        self.painter
                            .draw_line(px, ry + 0.5, px + pw, ry + 0.5, 1.0, &t.border);
                    }
                    self.painter.draw_text(
                        &rule.process_pattern,
                        Rect::new(
                            px + 16.0,
                            ry,
                            if pw < 540.0 { pw - 126.0 } else { 180.0 },
                            if pw < 540.0 { 32.0 } else { row_h },
                        ),
                        FontStyle::Mono,
                        TextAlign::Left,
                        &t.text_1,
                    );
                    match rule.action {
                        RuleAction::EcoQoS(on) => {
                            label_buf.clear();
                            label_buf.push_str(if on {
                                "启用效率模式"
                            } else {
                                "关闭效率模式"
                            });
                        }
                        action => action.write_label(&mut label_buf),
                    }
                    self.painter.draw_text(
                        &label_buf,
                        if pw < 540.0 {
                            Rect::new(px + 16.0, ry + 30.0, pw - 126.0, 30.0)
                        } else {
                            Rect::new(px + 200.0, ry, pw - 310.0, row_h)
                        },
                        FontStyle::Small,
                        TextAlign::Left,
                        &t.text_2,
                    );
                    self.draw_pill_switch(
                        Rect::new(px + pw - 92.0, ry + (row_h - 18.0) * 0.5, 32.0, 18.0),
                        rule.enabled,
                        UiAction::ToggleRule(idx),
                    );
                    let del_r = Rect::new(px + pw - 52.0, ry, 36.0, row_h);
                    self.painter.draw_text(
                        "删除",
                        del_r,
                        FontStyle::Small,
                        TextAlign::Right,
                        &t.danger,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: del_r,
                        action: UiAction::DeleteRule(idx),
                    });
                }
            }
            ry = rows_y + rules.len() as f32 * row_h;
            self.rules = rules;
        }
        y = ry + 18.0;

        page.y = y;
        self.label_buf = label_buf;
    }

    pub fn rule_memory_threshold(&self) -> Option<u64> {
        self.rule_memory_input
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|mb| *mb > 0 && mb.checked_mul(1024 * 1024).is_some())
    }

    pub fn current_rule_action(&self) -> RuleAction {
        match self.rule_action_idx % 3 {
            0 => RuleAction::EcoQoS(true),
            1 => RuleAction::Priority(PriorityClass::BelowNormal),
            _ => RuleAction::MemoryAlertMb(self.rule_memory_threshold().unwrap_or(0)),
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
            &t.text_1,
        );
        self.painter.draw_text(
            "选择预设强调色或自定义颜色",
            Rect::new(row.x + 16.0, row.y + 30.0, row.w - 32.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_2,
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
                self.painter.fill_rounded_rect(pr, 14.0, &t.accent_soft);
                self.painter.stroke_rounded_rect(pr, 14.0, 1.5, &t.accent);
            } else {
                self.painter
                    .fill_rounded_rect(pr, 14.0, &if hovered { t.hover } else { t.subtle });
                self.painter.stroke_rounded_rect(
                    pr,
                    14.0,
                    1.0,
                    &if hovered { t.border_strong } else { t.border },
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
                    .fill_circle(dot_cx - 2.3, dot_cy - 2.3, 2.2, &c1);
                self.painter
                    .fill_circle(dot_cx + 2.3, dot_cy - 2.3, 2.2, &c2);
                self.painter
                    .fill_circle(dot_cx - 2.3, dot_cy + 2.3, 2.2, &c3);
                self.painter
                    .fill_circle(dot_cx + 2.3, dot_cy + 2.3, 2.2, &c4);
            } else {
                self.painter.fill_circle(dot_cx, dot_cy, 4.8, &dot_col);
                if variant == AccentColor::Mono {
                    self.painter
                        .fill_circle(dot_cx + 1.5, dot_cy, 2.2, &t.ink_inv);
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
                &if active { t.text_1 } else { t.text_2 },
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
            &t.text_1,
        );
        self.painter.draw_text(
            desc,
            Rect::new(row.x + 16.0, row.y + 30.0, text_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_2,
        );

        let seg_r = if stacked {
            Rect::new(row.x + 16.0, row.y + 52.0, seg_w.min(row.w - 32.0), 26.0)
        } else {
            Rect::new(row.x + row.w - 16.0 - seg_w, row.y + 16.0, seg_w, 26.0)
        };
        self.painter.fill_rounded_rect(seg_r, 7.0, &t.track);
        let btn_w = (seg_r.w - 4.0) / options.len().max(1) as f32;
        for (i, (lbl, active, action)) in options.iter().enumerate() {
            let br = Rect::new(seg_r.x + 2.0 + i as f32 * btn_w, seg_r.y + 2.0, btn_w, 22.0);
            if *active {
                self.painter.fill_rounded_rect(br, 5.0, &t.surface);
            }
            self.painter.draw_text(
                lbl,
                br,
                FontStyle::Small,
                TextAlign::Center,
                &if *active { t.text_1 } else { t.text_2 },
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
            &t.text_1,
        );
        self.painter.draw_text(
            desc,
            Rect::new(row.x + 16.0, row.y + 30.0, row.w - 80.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_2,
        );
        self.draw_pill_switch(
            Rect::new(row.x + row.w - 48.0, row.y + 20.0, 32.0, 18.0),
            on,
            action,
        );
    }
}
