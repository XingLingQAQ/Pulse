//! Redesigned 6-section Settings page with live search, grouped cards,
//! 3-card theme picker (including Follow System), live floating widget preview stage,
//! 4 floating widget styles, taskbar/tray settings, monitoring presets & watchdog,
//! 4 global hotkey recorders, and system/config backup controls.

use std::fmt::Write as _;

use crate::painter::{FontStyle, Rect, TextAlign};
use crate::pill::{
    PillDisplayConfig, PillMetrics, PillStyle, draw_floating_pill_widget, pill_dimensions,
};
use crate::theme::{AccentColor, Theme, ThemeMode};
use crate::*;
use velt_core::{
    ByteUnit, CloseBehavior, METRIC_CPU, METRIC_DISK, METRIC_GPU, METRIC_MEM, METRIC_NET,
    METRIC_NPU, METRIC_TEMP, PillDoubleClickAction, PillSurface, PriorityClass, RuleAction,
    TaskbarLayoutMode, TrayIconStyle,
};
use velt_state::AppState;

pub(crate) const SETTINGS_CATEGORIES: [&str; 6] = [
    "外观与排版",
    "桌面浮窗",
    "状态栏与托盘",
    "监控与自动化",
    "快捷键与交互",
    "系统与配置",
];

const CATEGORY_SUBTITLES: [&str; 6] = [
    "主题色彩、字号缩放、密度与容量单位制",
    "独立桌面悬浮仪表 · 四套形态、材质与实时预览",
    "独立任务栏常驻状态栏排版与系统托盘动态图标",
    "场景方案预设、告警阈值、全屏避让与看门狗规则",
    "全局热键录制、窗口行为与表格防跳动设置",
    "开机自启、默认任务管理器、JSON 备份与版本更新",
];

const SIDEBAR_W: f32 = 196.0;
const GROUP_GAP: f32 = 22.0;
const CARD_RADIUS: f32 = 10.0;
const ROW_PAD_X: f32 = 16.0;

const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

const OPACITY_STOPS: [u8; 7] = [40, 50, 60, 70, 80, 90, 100];

impl VeltUi {
    #[inline(never)]
    pub(crate) fn draw_settings_tab(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let active = self.settings_category.min(SETTINGS_CATEGORIES.len() - 1);
        let wide = r.w >= 720.0;

        let content_area = if wide {
            let side = Rect::new(r.x, r.y, SIDEBAR_W, r.h);
            self.draw_settings_sidebar(side, active);
            Rect::new(r.x + SIDEBAR_W, r.y, (r.w - SIDEBAR_W).max(1.0), r.h)
        } else {
            let strip_h = 74.0;
            let strip = Rect::new(r.x, r.y, r.w, strip_h);
            self.draw_settings_compact_nav(strip, active);
            Rect::new(r.x, r.y + strip_h, r.w, (r.h - strip_h).max(1.0))
        };

        self.painter.fill_rect(content_area, &t.surface);
        let pw = (content_area.w - 48.0).clamp(260.0, 820.0);
        let px = (content_area.x + (content_area.w - pw) * 0.5).floor();
        let searching = !self.settings_search.trim().is_empty();

        // Full right pane is scrollable so the page title scrolls cleanly with content.
        let viewport = Rect::new(
            content_area.x,
            content_area.y,
            content_area.w,
            content_area.h.max(1.0),
        );
        self.list_scroll.viewport = viewport;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        let input_start = self.text_input_rects.len();
        let reveal_rules = std::mem::take(&mut self.settings_reveal_rules) && active == 3;
        let clip = self.painter.push_clip(viewport);

        for pass in 0..2 {
            #[cfg(test)]
            self.settings_row_bounds.borrow_mut().clear();
            let offset = self.list_scroll.offset;
            let mut page = Rect::new(px, viewport.y + 18.0 - offset, pw, 0.0);
            self.painter.fill_rect(viewport, &t.surface);

            // Scrollable page header (title + subtitle + divider)
            if searching {
                let mut buf = std::mem::take(&mut self.label_buf);
                buf.clear();
                let _ = write!(&mut buf, "搜索结果 · \"{}\"", self.settings_search.trim());
                self.painter.draw_text(
                    &buf,
                    Rect::new(page.x, page.y, page.w, 26.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.label_buf = buf;
                self.painter.draw_text(
                    "实时过滤全部 6 个设置分类中的匹配分组",
                    Rect::new(page.x, page.y + 28.0, page.w, 18.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
            } else {
                self.painter.draw_text(
                    SETTINGS_CATEGORIES[active],
                    Rect::new(page.x, page.y, page.w, 26.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.painter.draw_text(
                    CATEGORY_SUBTITLES[active],
                    Rect::new(page.x, page.y + 28.0, page.w, 18.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    &t.text_3,
                );
            }
            let div_y = page.y + 56.0;
            self.painter
                .draw_line(px, div_y + 0.5, px + pw, div_y + 0.5, 1.0, &t.border);
            page.y = div_y + 18.0;

            if searching {
                self.draw_settings_search_results(&mut page, state);
            } else {
                match active {
                    0 => self.draw_appearance_page(&mut page),
                    1 => self.draw_floating_pill_page(&mut page, state),
                    2 => self.draw_taskbar_tray_page(&mut page, state),
                    3 => self.draw_monitoring_page(&mut page),
                    4 => self.draw_hotkeys_interaction_page(&mut page),
                    _ => self.draw_system_config_page(&mut page, state),
                }
            }

            self.list_scroll.content_h = page.y + 28.0 - (viewport.y - offset);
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
            self.hit_regions.truncate(hit_start);
            self.dbl_regions.truncate(dbl_start);
            self.rclick_regions.truncate(rclick_start);
            self.text_input_rects.truncate(input_start);
        }

        drop(clip);
        self.clip_regions_since(hit_start, dbl_start, rclick_start, viewport);
    }

    fn draw_settings_sidebar(&mut self, side: Rect, active: usize) {
        let t = self.theme;
        let bg = if t.mode == ThemeMode::Dark {
            t.sidebar
        } else {
            rgb(0xFA, 0xFB, 0xFC)
        };
        self.painter.fill_rect(side, &bg);
        self.painter.draw_line(
            side.x + side.w - 0.5,
            side.y,
            side.x + side.w - 0.5,
            side.y + side.h,
            1.0,
            &t.border,
        );

        // Search box at top of left sidebar
        let search_r = Rect::new(side.x + 12.0, side.y + 14.0, side.w - 24.0, 30.0);
        let search_focused = self.is_input_focused(FocusedInput::SettingsSearch);
        let query = std::mem::take(&mut self.settings_search);
        self.draw_text_input(TextInputSpec {
            rect: search_r,
            text: &query,
            placeholder: "搜索设置项...",
            font: FontStyle::Small,
            radius: 7.0,
            bg: t.panel,
            border: if search_focused { t.ink } else { t.border },
            pad_left: 26.0,
            pad_right: if query.is_empty() { 10.0 } else { 24.0 },
            focused: search_focused,
            alpha: 1.0,
            focus_action: Some(UiAction::FocusSettingsSearch),
            clear_action: (!query.is_empty()).then_some((
                UiAction::ClearSettingsSearch,
                widgets::CloseBtnStyle::Ghost,
                true,
            )),
        });
        // Draw small magnifying glass icon inside search box
        let cx = search_r.x + 12.5;
        let cy = search_r.y + search_r.h * 0.5 - 0.5;
        self.painter.stroke_circle(cx, cy, 4.0, 1.2, &t.text_3);
        self.painter
            .draw_line(cx + 2.8, cy + 2.8, cx + 5.5, cy + 5.5, 1.2, &t.text_3);
        self.settings_search = query;

        // 6 navigation items
        let mut ny = search_r.y + search_r.h + 14.0;
        let searching = !self.settings_search.trim().is_empty();
        for (idx, label) in SETTINGS_CATEGORIES.iter().enumerate() {
            let item_r = Rect::new(side.x + 10.0, ny, side.w - 20.0, 34.0);
            let is_active = !searching && idx == active;
            let hovered =
                !self.any_overlay_open() && item_r.contains(self.hover_pos.0, self.hover_pos.1);

            if is_active {
                let active_bg = if t.mode == ThemeMode::Dark {
                    t.nav_active
                } else {
                    rgb(0xEF, 0xF1, 0xF4)
                };
                self.painter.fill_rounded_rect(item_r, 8.0, &active_bg);
                self.painter
                    .stroke_rounded_rect(item_r, 8.0, 1.0, &t.border);
            } else if hovered {
                self.painter.fill_rounded_rect(item_r, 8.0, &t.hover);
            }

            let icon_color = if is_active { t.text_1 } else { t.text_2 };
            let icon_r = Rect::new(item_r.x + 10.0, item_r.y + 9.0, 16.0, 16.0);
            self.draw_settings_nav_icon(idx, icon_r, &icon_color);

            let badge_w = if idx == 1 && self.floating_pill_enabled {
                34.0
            } else {
                0.0
            };
            self.painter.draw_text(
                label,
                Rect::new(
                    item_r.x + 32.0,
                    item_r.y,
                    item_r.w - 38.0 - badge_w,
                    item_r.h,
                ),
                if is_active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Body
                },
                TextAlign::Left,
                if is_active { &t.text_1 } else { &t.text_2 },
            );

            if idx == 1 && self.floating_pill_enabled {
                let badge = Rect::new(item_r.x + item_r.w - 36.0, item_r.y + 8.0, 28.0, 18.0);
                self.painter.fill_rounded_rect(badge, 4.0, &t.panel);
                self.painter.stroke_rounded_rect(badge, 4.0, 1.0, &t.border);
                self.painter.draw_text(
                    "已开",
                    badge,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_2,
                );
            }

            self.push_hit(item_r, UiAction::JumpSettingsSection(idx));
            ny += 38.0;
        }
    }

    fn draw_settings_compact_nav(&mut self, strip: Rect, active: usize) {
        let t = self.theme;
        self.painter.fill_rect(strip, &t.surface);
        let search_r = Rect::new(strip.x + 12.0, strip.y + 6.0, strip.w - 24.0, 26.0);
        let search_focused = self.is_input_focused(FocusedInput::SettingsSearch);
        let query = std::mem::take(&mut self.settings_search);
        self.draw_text_input(TextInputSpec {
            rect: search_r,
            text: &query,
            placeholder: "搜索设置项...",
            font: FontStyle::Small,
            radius: 6.0,
            bg: t.panel,
            border: if search_focused { t.ink } else { t.border },
            pad_left: 10.0,
            pad_right: if query.is_empty() { 10.0 } else { 22.0 },
            focused: search_focused,
            alpha: 1.0,
            focus_action: Some(UiAction::FocusSettingsSearch),
            clear_action: (!query.is_empty()).then_some((
                UiAction::ClearSettingsSearch,
                widgets::CloseBtnStyle::Ghost,
                true,
            )),
        });
        self.settings_search = query;

        let tab_y = strip.y + 38.0;
        let gap = 4.0;
        let avail_w = (strip.w - 24.0 - gap * 5.0).max(60.0);
        let tab_w = (avail_w / 6.0).floor();
        let short_labels = ["外观", "浮窗", "状态栏", "监控", "快捷键", "系统"];
        for (idx, label) in short_labels.iter().enumerate() {
            let tr = Rect::new(
                strip.x + 12.0 + idx as f32 * (tab_w + gap),
                tab_y,
                tab_w,
                28.0,
            );
            let is_active = idx == active;
            if is_active {
                self.painter.fill_rounded_rect(tr, 6.0, &t.nav_active);
                self.painter.stroke_rounded_rect(tr, 6.0, 1.0, &t.border);
            }
            self.painter.draw_text(
                label,
                tr,
                FontStyle::Small,
                TextAlign::Center,
                if is_active { &t.text_1 } else { &t.text_2 },
            );
            self.push_hit(tr, UiAction::JumpSettingsSection(idx));
        }
        self.painter.draw_line(
            strip.x,
            strip.y + strip.h - 0.5,
            strip.x + strip.w,
            strip.y + strip.h - 0.5,
            1.0,
            &t.border,
        );
    }

    fn draw_settings_nav_icon(&self, idx: usize, r: Rect, color: &D2D1_COLOR_F) {
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        match idx {
            0 => {
                // Palette icon
                self.painter.stroke_circle(cx, cy, 5.8, 1.25, color);
                self.painter.fill_circle(cx - 2.0, cy - 1.5, 1.1, color);
                self.painter.fill_circle(cx + 1.5, cy - 2.0, 1.1, color);
                self.painter.fill_circle(cx - 1.5, cy + 2.0, 1.1, color);
            }
            1 => {
                // Layers / floating window icon
                self.painter.stroke_rounded_rect(
                    Rect::new(r.x + 2.0, r.y + 3.0, 12.0, 7.0),
                    2.0,
                    1.2,
                    color,
                );
                self.painter
                    .draw_line(r.x + 4.0, r.y + 12.5, r.x + 12.0, r.y + 12.5, 1.2, color);
            }
            2 => {
                // Taskbar & dock icon
                self.painter.stroke_rounded_rect(
                    Rect::new(r.x + 2.0, r.y + 2.5, 12.0, 11.0),
                    2.0,
                    1.2,
                    color,
                );
                self.painter
                    .draw_line(r.x + 2.5, r.y + 10.0, r.x + 13.5, r.y + 10.0, 1.1, color);
            }
            3 => {
                // Shield / monitoring icon
                self.painter
                    .draw_line(cx, r.y + 2.0, r.x + 13.0, r.y + 4.5, 1.2, color);
                self.painter
                    .draw_line(r.x + 13.0, r.y + 4.5, r.x + 12.0, r.y + 10.5, 1.2, color);
                self.painter
                    .draw_line(r.x + 12.0, r.y + 10.5, cx, r.y + 14.0, 1.2, color);
                self.painter
                    .draw_line(cx, r.y + 14.0, r.x + 4.0, r.y + 10.5, 1.2, color);
                self.painter
                    .draw_line(r.x + 4.0, r.y + 10.5, r.x + 3.0, r.y + 4.5, 1.2, color);
                self.painter
                    .draw_line(r.x + 3.0, r.y + 4.5, cx, r.y + 2.0, 1.2, color);
            }
            4 => {
                // Keyboard / hotkeys icon
                self.painter.stroke_rounded_rect(
                    Rect::new(r.x + 1.5, r.y + 4.0, 13.0, 8.5),
                    2.0,
                    1.2,
                    color,
                );
                self.painter
                    .draw_line(r.x + 4.0, r.y + 7.0, r.x + 6.0, r.y + 7.0, 1.2, color);
                self.painter
                    .draw_line(r.x + 7.5, r.y + 7.0, r.x + 9.5, r.y + 7.0, 1.2, color);
                self.painter
                    .draw_line(r.x + 5.0, r.y + 10.0, r.x + 11.0, r.y + 10.0, 1.2, color);
            }
            _ => {
                // Sliders / system config icon
                self.painter
                    .draw_line(r.x + 2.5, r.y + 4.5, r.x + 13.5, r.y + 4.5, 1.2, color);
                self.painter
                    .draw_line(r.x + 2.5, r.y + 8.5, r.x + 13.5, r.y + 8.5, 1.2, color);
                self.painter
                    .draw_line(r.x + 2.5, r.y + 12.5, r.x + 13.5, r.y + 12.5, 1.2, color);
                self.painter.fill_circle(r.x + 6.0, r.y + 4.5, 1.6, color);
                self.painter.fill_circle(r.x + 10.5, r.y + 8.5, 1.6, color);
                self.painter.fill_circle(r.x + 5.5, r.y + 12.5, 1.6, color);
            }
        }
    }

    fn draw_group_header(&self, page: &mut Rect, title: &str, right_hint: Option<&str>) {
        let t = self.theme;
        let h = 22.0;
        if let Some(hint) = right_hint {
            let split = (page.w * 0.48).min(280.0);
            self.painter.draw_text(
                title,
                Rect::new(page.x, page.y, split, h),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            if page.w >= 420.0 {
                self.painter.draw_text(
                    hint,
                    Rect::new(page.x + split, page.y, page.w - split, h),
                    FontStyle::Small,
                    TextAlign::Right,
                    &t.text_3,
                );
            }
        } else {
            self.painter.draw_text(
                title,
                Rect::new(page.x, page.y, page.w, h),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
        }
        page.y += 28.0;
    }

    fn draw_grouped_card_shell(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let t = self.theme;
        let card = Rect::new(x, y, w, h);
        self.painter.fill_rounded_rect(card, CARD_RADIUS, &t.panel);
        self.painter
            .stroke_rounded_rect(card, CARD_RADIUS, 1.0, &t.border);
        #[cfg(test)]
        self.settings_row_bounds.borrow_mut().push(card);
        card
    }

    fn grouped_row_height(card_w: f32, control_w: f32) -> f32 {
        if card_w < control_w + 180.0 {
            92.0
        } else {
            62.0
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_grouped_row(
        &self,
        card_x: f32,
        row_y: f32,
        card_w: f32,
        row_h: f32,
        divider: bool,
        title: &str,
        desc: &str,
        control_size: (f32, f32),
    ) -> Rect {
        let t = self.theme;
        if divider {
            self.painter.draw_line(
                card_x + ROW_PAD_X,
                row_y + 0.5,
                card_x + card_w - ROW_PAD_X,
                row_y + 0.5,
                1.0,
                &t.border,
            );
        }
        let stacked = card_w < control_size.0 + 180.0;
        let text_w = if stacked {
            (card_w - ROW_PAD_X * 2.0).max(40.0)
        } else {
            (card_w - ROW_PAD_X * 2.0 - control_size.0 - 16.0).max(40.0)
        };
        let title_y = if stacked { row_y + 10.0 } else { row_y + 12.0 };
        self.painter.draw_text(
            title,
            Rect::new(card_x + ROW_PAD_X, title_y, text_w, 20.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        self.painter.draw_text(
            desc,
            Rect::new(card_x + ROW_PAD_X, title_y + 20.0, text_w, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_3,
        );
        if stacked {
            let cw = control_size.0.min((card_w - ROW_PAD_X * 2.0).max(32.0));
            Rect::new(
                card_x + ROW_PAD_X,
                row_y + row_h - control_size.1 - 10.0,
                cw,
                control_size.1,
            )
        } else {
            Rect::new(
                card_x + card_w - ROW_PAD_X - control_size.0,
                row_y + (row_h - control_size.1) * 0.5,
                control_size.0,
                control_size.1,
            )
        }
    }

    fn draw_segmented_control(&mut self, r: Rect, items: &[(&str, bool, UiAction)]) {
        if items.is_empty() {
            return;
        }
        let t = self.theme;
        let track_bg = if t.mode == ThemeMode::Dark {
            t.sidebar
        } else {
            rgb(0xF1, 0xF3, 0xF5)
        };
        self.painter.fill_rounded_rect(r, 7.0, &track_bg);
        self.painter.stroke_rounded_rect(r, 7.0, 1.0, &t.border);

        let pad = 2.5;
        let gap = 2.0;
        let n = items.len() as f32;
        let item_w = ((r.w - pad * 2.0 - gap * (n - 1.0)) / n).max(20.0);
        let item_h = (r.h - pad * 2.0).max(16.0);

        for (i, (label, selected, action)) in items.iter().enumerate() {
            let ir = Rect::new(
                r.x + pad + i as f32 * (item_w + gap),
                r.y + pad,
                item_w,
                item_h,
            );
            let hovered =
                !self.any_overlay_open() && ir.contains(self.hover_pos.0, self.hover_pos.1);
            if *selected {
                self.painter.fill_rounded_rect(ir, 5.5, &t.panel);
                self.painter.stroke_rounded_rect(ir, 5.5, 1.0, &t.border);
            } else if hovered {
                self.painter.fill_rounded_rect(ir, 5.5, &t.hover);
            }
            self.painter.draw_text(
                label,
                ir,
                FontStyle::Small,
                TextAlign::Center,
                if *selected { &t.text_1 } else { &t.text_2 },
            );
            self.push_hit(ir, action.clone());
        }
    }

    fn draw_checkmark(&self, cx: f32, cy: f32, color: &D2D1_COLOR_F) {
        self.painter
            .draw_line(cx - 4.0, cy, cx - 1.0, cy + 3.0, 1.6, color);
        self.painter
            .draw_line(cx - 1.0, cy + 3.0, cx + 4.5, cy - 3.0, 1.6, color);
    }

    fn draw_trash_icon(&self, r: Rect, color: &D2D1_COLOR_F) {
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        self.painter
            .draw_line(cx - 5.0, cy - 4.0, cx + 5.0, cy - 4.0, 1.2, color);
        self.painter
            .draw_line(cx - 2.0, cy - 6.0, cx + 2.0, cy - 6.0, 1.2, color);
        self.painter
            .stroke_rounded_rect(Rect::new(cx - 4.0, cy - 4.0, 8.0, 9.5), 1.5, 1.2, color);
        self.painter
            .draw_line(cx - 1.5, cy - 1.5, cx - 1.5, cy + 3.0, 1.0, color);
        self.painter
            .draw_line(cx + 1.5, cy - 1.5, cx + 1.5, cy + 3.0, 1.0, color);
    }

    fn search_matches(&self, keywords: &str) -> bool {
        let q = self.settings_search.trim();
        if q.is_empty() {
            return true;
        }
        keywords.to_lowercase().contains(&q.to_lowercase())
    }

    fn draw_settings_search_results(&mut self, page: &mut Rect, state: &AppState) {
        let mut any = false;
        if self
            .search_matches("主题 浅色 深色 暗色 跟随系统 陶瓷 深碳 外观 theme light dark system")
        {
            self.draw_appearance_theme_group(page);
            any = true;
        }
        if self.search_matches(
            "强调色 配色 主题色 纯黑白 多色 电光蓝 翡翠绿 博朗朱橙 极光紫 自定义 hex accent color",
        ) {
            self.draw_appearance_accent_group(page);
            any = true;
        }
        if self.search_matches(
            "缩放 字号 字体 密度 行高 紧凑 标准 宽松 单位 字节 kb kib gb font density unit",
        ) {
            self.draw_appearance_typography_group(page);
            any = true;
        }
        if self.search_matches("桌面浮窗 悬浮窗 预览 灵动胶囊 精工面板 极简微条 环形仪表 材质 不透明度 透明度 指标 双击 锁定 磁吸 穿透 pill float") {
            self.draw_floating_pill_page(page, state);
            any = true;
        }
        if self.search_matches(
            "任务栏 状态栏 停靠 对齐 靠左 居中 靠右 托盘 动态图标 走势 占比柱 数字 taskbar tray",
        ) {
            self.draw_taskbar_tray_page(page, state);
            any = true;
        }
        if self.search_matches("监控 自动化 场景 平衡办公 开发者 游戏免打扰 采样 刷新 频率 processor utility 异常检测 告警 阈值 全屏 避让 看门狗 规则 watchdog") {
            self.draw_monitoring_page(page);
            any = true;
        }
        if self.search_matches("快捷键 热键 录制 清理内存 探测器 默认启动视图 关闭按钮 托盘 置顶 悬停 冻结排序 hotkey shortcut") {
            self.draw_hotkeys_interaction_page(page);
            any = true;
        }
        if self.search_matches("开机自启 管理员 uac ifeo 默认任务管理器 硬件加速 direct2d 导出 导入 json 恢复默认 更新 版本 关于 autostart update") {
            self.draw_system_config_page(page, state);
            any = true;
        }
        if !any {
            let empty_r = Rect::new(page.x, page.y + 24.0, page.w, 80.0);
            widgets::draw_empty_state(
                &self.painter,
                &self.theme,
                empty_r,
                "未找到匹配的设置项，请尝试其他关键词",
                None,
                None,
            );
            page.y += 120.0;
        }
    }

    // =========================================================================
    // Page 0: 外观与排版 (Screenshot 1 + Follow System)
    // =========================================================================

    fn draw_appearance_page(&mut self, page: &mut Rect) {
        self.draw_appearance_theme_group(page);
        self.draw_appearance_accent_group(page);
        self.draw_appearance_typography_group(page);
    }

    fn draw_appearance_theme_group(&mut self, page: &mut Rect) {
        self.draw_group_header(page, "主题外观", None);
        let t = self.theme;
        let cols = if page.w >= 540.0 { 3 } else { 1 };
        let gap = 12.0;
        let card_w = if cols == 3 {
            ((page.w - gap * 2.0) / 3.0).floor()
        } else {
            page.w
        };
        let card_h = 136.0;
        let cards = [
            (
                "陶瓷浅色",
                "清爽纯白 · 适合日常办公",
                !self.theme_follow_system && t.mode == ThemeMode::Light,
                UiAction::SetThemeDark(false),
                0u8,
            ),
            (
                "深碳暗色",
                "低眩光深灰 · 护眼专注",
                !self.theme_follow_system && t.mode == ThemeMode::Dark,
                UiAction::SetThemeDark(true),
                1u8,
            ),
            (
                "跟随系统",
                "自动同步 Windows 浅色/深色主题",
                self.theme_follow_system,
                UiAction::SetThemeFollowSystem,
                2u8,
            ),
        ];

        for (i, (title, desc, selected, action, kind)) in cards.iter().enumerate() {
            let cx = if cols == 3 {
                page.x + i as f32 * (card_w + gap)
            } else {
                page.x
            };
            let cy = if cols == 3 {
                page.y
            } else {
                page.y + i as f32 * (card_h + 10.0)
            };
            let cr = Rect::new(cx, cy, card_w, card_h);
            let hovered =
                !self.any_overlay_open() && cr.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.fill_rounded_rect(cr, CARD_RADIUS, &t.panel);
            let border = if *selected {
                t.ink
            } else if hovered {
                t.border_strong
            } else {
                t.border
            };
            self.painter.stroke_rounded_rect(
                cr,
                CARD_RADIUS,
                if *selected { 1.6 } else { 1.0 },
                &border,
            );
            #[cfg(test)]
            self.settings_row_bounds.borrow_mut().push(cr);

            // Mini wireframe preview box
            let pre = Rect::new(cr.x + 10.0, cr.y + 10.0, cr.w - 20.0, 72.0);
            self.draw_theme_mini_preview(pre, *kind);

            // Bottom title + description + selected checkmark
            self.painter.draw_text(
                title,
                Rect::new(cr.x + 12.0, cr.y + 90.0, cr.w - 40.0, 20.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                desc,
                Rect::new(cr.x + 12.0, cr.y + 110.0, cr.w - 24.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            if *selected {
                let badge_cx = cr.x + cr.w - 20.0;
                let badge_cy = cr.y + 100.0;
                self.painter.fill_circle(badge_cx, badge_cy, 8.0, &t.ink);
                self.draw_checkmark(badge_cx, badge_cy, &t.panel);
            }
            self.push_hit(cr, action.clone());
        }
        page.y += if cols == 3 {
            card_h + GROUP_GAP
        } else {
            3.0 * card_h + 20.0 + GROUP_GAP
        };
    }

    fn draw_theme_mini_preview(&self, pre: Rect, kind: u8) {
        let light_bg = rgb(0xF6, 0xF7, 0xF9);
        let light_panel = rgb(0xFF, 0xFF, 0xFF);
        let light_line = rgb(0xE2, 0xE5, 0xEB);
        let light_bar = rgb(0xD0, 0xD5, 0xDD);
        let dark_bg = rgb(0x14, 0x15, 0x19);
        let dark_panel = rgb(0x1E, 0x20, 0x26);
        let dark_line = rgb(0x2E, 0x31, 0x3A);
        let dark_bar = rgb(0x3F, 0x44, 0x51);
        let accent = self.theme.accent;

        match kind {
            0 => {
                // Light wireframe
                self.painter.fill_rounded_rect(pre, 6.0, &light_bg);
                self.painter.stroke_rounded_rect(pre, 6.0, 1.0, &light_line);
                self.painter.fill_rounded_rect(
                    Rect::new(pre.x + 6.0, pre.y + 8.0, 22.0, pre.h - 16.0),
                    3.0,
                    &light_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(pre.x + 34.0, pre.y + 8.0, pre.w - 42.0, 22.0),
                    3.0,
                    &light_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(pre.x + 34.0, pre.y + 36.0, pre.w - 42.0, 28.0),
                    3.0,
                    &light_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        pre.x + 40.0,
                        pre.y + 15.0,
                        (pre.w - 64.0).max(16.0) * 0.55,
                        5.0,
                    ),
                    2.5,
                    &accent,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        pre.x + 40.0,
                        pre.y + 44.0,
                        (pre.w - 64.0).max(16.0) * 0.75,
                        4.0,
                    ),
                    2.0,
                    &light_bar,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        pre.x + 40.0,
                        pre.y + 52.0,
                        (pre.w - 64.0).max(16.0) * 0.45,
                        4.0,
                    ),
                    2.0,
                    &light_bar,
                );
            }
            1 => {
                // Dark wireframe
                self.painter.fill_rounded_rect(pre, 6.0, &dark_bg);
                self.painter.stroke_rounded_rect(pre, 6.0, 1.0, &dark_line);
                self.painter.fill_rounded_rect(
                    Rect::new(pre.x + 6.0, pre.y + 8.0, 22.0, pre.h - 16.0),
                    3.0,
                    &dark_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(pre.x + 34.0, pre.y + 8.0, pre.w - 42.0, 22.0),
                    3.0,
                    &dark_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(pre.x + 34.0, pre.y + 36.0, pre.w - 42.0, 28.0),
                    3.0,
                    &dark_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        pre.x + 40.0,
                        pre.y + 15.0,
                        (pre.w - 64.0).max(16.0) * 0.55,
                        5.0,
                    ),
                    2.5,
                    &accent,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        pre.x + 40.0,
                        pre.y + 44.0,
                        (pre.w - 64.0).max(16.0) * 0.75,
                        4.0,
                    ),
                    2.0,
                    &dark_bar,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        pre.x + 40.0,
                        pre.y + 52.0,
                        (pre.w - 64.0).max(16.0) * 0.45,
                        4.0,
                    ),
                    2.0,
                    &dark_bar,
                );
            }
            _ => {
                // Split light + dark wireframe for Follow System
                let half = (pre.w * 0.5).floor();
                let left_r = Rect::new(pre.x, pre.y, half, pre.h);
                let right_r = Rect::new(pre.x + half, pre.y, pre.w - half, pre.h);
                self.painter.fill_rounded_rect(pre, 6.0, &light_bg);
                self.painter.fill_rect(right_r, &dark_bg);
                // Left mini blocks
                self.painter.fill_rounded_rect(
                    Rect::new(
                        left_r.x + 8.0,
                        left_r.y + 10.0,
                        (half - 16.0).max(12.0),
                        22.0,
                    ),
                    3.0,
                    &light_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        left_r.x + 8.0,
                        left_r.y + 38.0,
                        (half - 16.0).max(12.0),
                        24.0,
                    ),
                    3.0,
                    &light_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        left_r.x + 14.0,
                        left_r.y + 18.0,
                        (half - 28.0).max(10.0) * 0.7,
                        4.5,
                    ),
                    2.0,
                    &accent,
                );
                // Right mini blocks
                self.painter.fill_rounded_rect(
                    Rect::new(
                        right_r.x + 8.0,
                        right_r.y + 10.0,
                        (right_r.w - 16.0).max(12.0),
                        22.0,
                    ),
                    3.0,
                    &dark_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        right_r.x + 8.0,
                        right_r.y + 38.0,
                        (right_r.w - 16.0).max(12.0),
                        24.0,
                    ),
                    3.0,
                    &dark_panel,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        right_r.x + 14.0,
                        right_r.y + 18.0,
                        (right_r.w - 28.0).max(10.0) * 0.7,
                        4.5,
                    ),
                    2.0,
                    &accent,
                );
                self.painter.draw_line(
                    pre.x + half,
                    pre.y + 1.0,
                    pre.x + half,
                    pre.y + pre.h - 1.0,
                    1.0,
                    &self.theme.border,
                );
                self.painter
                    .stroke_rounded_rect(pre, 6.0, 1.0, &self.theme.border);
            }
        }
    }

    fn draw_appearance_accent_group(&mut self, page: &mut Rect) {
        self.draw_group_header(
            page,
            "主题强调色",
            Some("应用于焦点控件、图表线条与活动指示"),
        );
        let t = self.theme;
        let mut custom_buf = std::mem::take(&mut self.label_buf);
        custom_buf.clear();
        if let Some(hex) = self.custom_accent_hex {
            let _ = write!(&mut custom_buf, "自定义 #{hex:06X}");
        } else {
            custom_buf.push_str("自定义 #0F766E");
        }

        let pill_specs: [(&str, AccentColor, D2D1_COLOR_F, f32); 7] = [
            ("纯黑白", AccentColor::Mono, t.ink, 74.0),
            (
                "多色分指标",
                AccentColor::Multi,
                rgb(0x25, 0x63, 0xEB),
                96.0,
            ),
            ("电光蓝", AccentColor::Cobalt, rgb(0x25, 0x63, 0xEB), 74.0),
            ("翡翠绿", AccentColor::Emerald, rgb(0x05, 0x96, 0x69), 74.0),
            ("博朗朱橙", AccentColor::Orange, rgb(0xEA, 0x58, 0x0C), 86.0),
            ("极光紫", AccentColor::Violet, rgb(0x7C, 0x3A, 0xED), 74.0),
            (
                custom_buf.as_str(),
                AccentColor::Custom,
                self.custom_accent_hex
                    .map(|h| {
                        rgb(
                            ((h >> 16) & 0xFF) as u8,
                            ((h >> 8) & 0xFF) as u8,
                            (h & 0xFF) as u8,
                        )
                    })
                    .unwrap_or_else(|| rgb(0x0F, 0x76, 0x6E)),
                122.0,
            ),
        ];

        // Compute wrap rows for pills
        let inner_w = (page.w - ROW_PAD_X * 2.0).max(120.0);
        let gap_x = 8.0;
        let gap_y = 8.0;
        let pill_h = 30.0;
        let mut rows = 1usize;
        let mut cur_x = 0.0f32;
        for (_, _, _, pw) in &pill_specs {
            let w = (*pw).min(inner_w);
            if cur_x > 0.0 && cur_x + w > inner_w {
                rows += 1;
                cur_x = w + gap_x;
            } else {
                cur_x += w + gap_x;
            }
        }
        let custom_open = self.accent_color == AccentColor::Custom;
        let card_h = 14.0
            + rows as f32 * pill_h
            + (rows.saturating_sub(1)) as f32 * gap_y
            + 14.0
            + if custom_open { 46.0 } else { 0.0 };
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, card_h);

        let mut x = card.x + ROW_PAD_X;
        let mut y = card.y + 14.0;
        for (label, accent, dot_color, pw) in pill_specs {
            let w = pw.min(inner_w);
            if x > card.x + ROW_PAD_X && x + w > card.x + card.w - ROW_PAD_X + 0.5 {
                x = card.x + ROW_PAD_X;
                y += pill_h + gap_y;
            }
            let pr = Rect::new(x, y, w, pill_h);
            let selected = self.accent_color == accent;
            let hovered =
                !self.any_overlay_open() && pr.contains(self.hover_pos.0, self.hover_pos.1);
            let bg = if selected {
                if t.mode == ThemeMode::Dark {
                    t.nav_active
                } else {
                    rgb(0xF3, 0xF4, 0xF6)
                }
            } else if hovered {
                t.hover
            } else {
                t.panel
            };
            self.painter.fill_rounded_rect(pr, 15.0, &bg);
            self.painter.stroke_rounded_rect(
                pr,
                15.0,
                if selected { 1.5 } else { 1.0 },
                if selected { &t.ink } else { &t.border },
            );
            if accent == AccentColor::Multi {
                self.painter.fill_circle(
                    pr.x + 12.0,
                    pr.y + pr.h * 0.5,
                    3.5,
                    &rgb(0x25, 0x63, 0xEB),
                );
                self.painter.fill_circle(
                    pr.x + 16.0,
                    pr.y + pr.h * 0.5,
                    3.5,
                    &rgb(0x10, 0xB9, 0x81),
                );
                self.painter.draw_text(
                    label,
                    Rect::new(pr.x + 23.0, pr.y, pr.w - 28.0, pr.h),
                    FontStyle::Small,
                    TextAlign::Left,
                    if selected { &t.text_1 } else { &t.text_2 },
                );
            } else {
                self.painter
                    .fill_circle(pr.x + 13.0, pr.y + pr.h * 0.5, 4.0, &dot_color);
                self.painter.draw_text(
                    label,
                    Rect::new(pr.x + 22.0, pr.y, pr.w - 28.0, pr.h),
                    FontStyle::Small,
                    TextAlign::Left,
                    if selected { &t.text_1 } else { &t.text_2 },
                );
            }
            self.push_hit(pr, UiAction::SetAccentColor(accent as u8));
            x += w + gap_x;
        }
        self.label_buf = custom_buf;

        if custom_open {
            let cy = y + pill_h + 12.0;
            self.painter.draw_line(
                card.x + ROW_PAD_X,
                cy - 4.0,
                card.x + card.w - ROW_PAD_X,
                cy - 4.0,
                1.0,
                &t.border,
            );
            self.painter.draw_text(
                "自定义 HEX 颜色",
                Rect::new(card.x + ROW_PAD_X, cy + 4.0, 140.0, 28.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_2,
            );
            let inp_w = 112.0;
            let btn_w = 56.0;
            let btn_r = Rect::new(card.x + card.w - ROW_PAD_X - btn_w, cy + 4.0, btn_w, 28.0);
            let inp_r = Rect::new(btn_r.x - 8.0 - inp_w, cy + 4.0, inp_w, 28.0);
            let focused = self.is_input_focused(FocusedInput::CustomAccent);
            let hex_txt = std::mem::take(&mut self.custom_accent_input);
            self.draw_text_input(TextInputSpec {
                rect: inp_r,
                text: &hex_txt,
                placeholder: "#0F766E",
                font: FontStyle::SmallMono,
                radius: 6.0,
                bg: t.subtle,
                border: if focused { t.ink } else { t.border },
                pad_left: 8.0,
                pad_right: 8.0,
                focused,
                alpha: 1.0,
                focus_action: Some(UiAction::FocusCustomAccentInput),
                clear_action: None,
            });
            self.custom_accent_input = hex_txt;
            self.draw_outline_btn(btn_r, "应用", true, false, UiAction::ApplyCustomAccent);
        }

        page.y += card_h + GROUP_GAP;
    }

    fn draw_appearance_typography_group(&mut self, page: &mut Rect) {
        self.draw_group_header(page, "排版密度与计量单位", None);
        let h1 = Self::grouped_row_height(page.w, 174.0);
        let h2 = Self::grouped_row_height(page.w, 174.0);
        let h3 = Self::grouped_row_height(page.w, 246.0);
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, h1 + h2 + h3);

        let mut ry = card.y;
        let c1 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h1,
            false,
            "界面文字缩放",
            "全局微调文字尺寸以适配高分屏或笔记本小屏",
            (174.0, 30.0),
        );
        self.draw_segmented_control(
            c1,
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
        );
        ry += h1;

        let c2 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h2,
            true,
            "表格行密度",
            "控制进程、服务与端口列表的垂直留白与信息容量",
            (174.0, 30.0),
        );
        self.draw_segmented_control(
            c2,
            &[
                ("紧凑", self.row_density == 0, UiAction::SetRowDensity(0)),
                ("标准", self.row_density == 1, UiAction::SetRowDensity(1)),
                ("宽松", self.row_density == 2, UiAction::SetRowDensity(2)),
            ],
        );
        ry += h2;

        let unit_desc = match self.byte_unit {
            ByteUnit::Legacy => "实时作用于全部页面 · 1024 MB 当前显示为 1.00 GB",
            ByteUnit::BinaryIec => "实时作用于全部页面 · 1024 MiB 当前显示为 1.00 GiB",
            ByteUnit::DecimalSi => "实时作用于全部页面 · 1024 MB 当前显示为 1.02 GB",
        };
        let c3 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h3,
            true,
            "容量与速率单位制",
            unit_desc,
            (246.0, 30.0),
        );
        self.draw_segmented_control(
            c3,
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
        );

        page.y += h1 + h2 + h3 + GROUP_GAP;
    }

    // =========================================================================
    // Page 1: 桌面浮窗 (Screenshots 2, 3, 4, 5, 6)
    // =========================================================================

    fn draw_floating_pill_page(&mut self, page: &mut Rect, state: &AppState) {
        self.draw_floating_preview_stage(page, state);
        self.draw_floating_style_cards(page);
        self.draw_floating_material_metrics_card(page);
        self.draw_floating_interaction_card(page);
    }

    fn draw_floating_preview_stage(&mut self, page: &mut Rect, state: &AppState) {
        let t = self.theme;
        let stacked_hdr = page.w < 540.0;
        let hdr_h = if stacked_hdr { 72.0 } else { 46.0 };
        let stage_h = 186.0;
        let card_h = hdr_h + stage_h + 14.0;
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, card_h);

        // Card header row
        self.painter.draw_text(
            "实时样式预览台",
            Rect::new(card.x + ROW_PAD_X, card.y + 12.0, 120.0, 22.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        if page.w >= 460.0 {
            self.painter.draw_text(
                "· 独立于任务栏状态栏",
                Rect::new(card.x + ROW_PAD_X + 104.0, card.y + 13.0, 180.0, 20.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
        }

        let toggle_w = 132.0;
        let wall_w = 136.0;
        let (wall_r, toggle_r) = if stacked_hdr {
            (
                Rect::new(card.x + ROW_PAD_X, card.y + 38.0, wall_w, 26.0),
                Rect::new(
                    card.x + card.w - ROW_PAD_X - toggle_w,
                    card.y + 38.0,
                    toggle_w,
                    26.0,
                ),
            )
        } else {
            (
                Rect::new(
                    card.x + card.w - ROW_PAD_X - toggle_w - 8.0 - wall_w,
                    card.y + 10.0,
                    wall_w,
                    26.0,
                ),
                Rect::new(
                    card.x + card.w - ROW_PAD_X - toggle_w,
                    card.y + 10.0,
                    toggle_w,
                    26.0,
                ),
            )
        };
        self.draw_segmented_control(
            wall_r,
            &[
                (
                    "浅色壁纸",
                    !self.pill_preview_dark,
                    UiAction::SetPillPreviewDark(false),
                ),
                (
                    "深色壁纸",
                    self.pill_preview_dark,
                    UiAction::SetPillPreviewDark(true),
                ),
            ],
        );

        // Solid primary toggle button
        let pill_on = self.floating_pill_enabled;
        let btn_bg = if pill_on { t.ink } else { t.subtle };
        let btn_fg = if pill_on { t.panel } else { t.text_1 };
        self.painter.fill_rounded_rect(toggle_r, 6.0, &btn_bg);
        if !pill_on {
            self.painter
                .stroke_rounded_rect(toggle_r, 6.0, 1.0, &t.border);
        }
        self.painter.draw_text(
            if pill_on {
                "桌面显示中 · 隐藏"
            } else {
                "点击在桌面显示"
            },
            toggle_r,
            FontStyle::Small,
            TextAlign::Center,
            &btn_fg,
        );
        self.push_hit(toggle_r, UiAction::ToggleFloatingPill);

        // Dot-grid preview canvas
        let stage = Rect::new(
            card.x + ROW_PAD_X,
            card.y + hdr_h,
            card.w - ROW_PAD_X * 2.0,
            stage_h,
        );
        let stage_bg = if self.pill_preview_dark {
            rgb(0x13, 0x15, 0x1A)
        } else {
            rgb(0xF5, 0xF6, 0xF8)
        };
        let dot_col = if self.pill_preview_dark {
            rgba(0xFF, 0xFF, 0xFF, 0.10)
        } else {
            rgba(0x18, 0x18, 0x1B, 0.10)
        };
        self.painter.fill_rounded_rect(stage, 8.0, &stage_bg);
        self.painter.stroke_rounded_rect(stage, 8.0, 1.0, &t.border);

        // Vector dot-grid pattern
        let step = 16.0;
        let mut dy = stage.y + 12.0;
        while dy < stage.y + stage.h - 8.0 {
            let mut dx = stage.x + 12.0;
            while dx < stage.x + stage.w - 8.0 {
                self.painter.fill_circle(dx, dy, 0.9, &dot_col);
                dx += step;
            }
            dy += step;
        }

        // Render live floating pill widget centered in stage
        let metrics = self.live_preview_pill_metrics(state);
        let cfg = PillDisplayConfig {
            style: PillStyle::from_u8(self.floating_pill_style),
            surface: self.floating_pill_surface,
            byte_unit: self.byte_unit,
            metrics: self.floating_pill_metrics,
            show_bars: self.floating_pill_show_bars,
        };
        let (pw, ph) = pill_dimensions(&cfg, metrics.gpu_pct.is_some(), metrics.disk_pct.is_some());
        let pill_rect = Rect::new(
            (stage.x + (stage.w - pw) * 0.5).floor(),
            (stage.y + (stage.h - ph) * 0.5).floor(),
            pw.min(stage.w - 16.0),
            ph.min(stage.h - 16.0),
        );
        let mut preview_theme = if self.pill_preview_dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        preview_theme.accent = t.accent;
        preview_theme.accent_soft = t.accent_soft;

        // Soft drop shadow behind preview widget
        let shadow_r = match cfg.style {
            PillStyle::Compact => pill_rect.h * 0.5,
            PillStyle::Micro => 12.0,
            PillStyle::Card | PillStyle::Ring => 14.0,
        };
        let shadow_col = if self.pill_preview_dark {
            rgba(0x00, 0x00, 0x00, 0.45)
        } else {
            rgba(0x0F, 0x17, 0x2A, 0.08)
        };
        self.painter.fill_rounded_rect(
            Rect::new(pill_rect.x, pill_rect.y + 4.0, pill_rect.w, pill_rect.h),
            shadow_r,
            &shadow_col,
        );

        let mut text_buf = std::mem::take(&mut self.label_buf);
        let clip_stage = self.painter.push_clip(stage);
        draw_floating_pill_widget(
            &self.painter,
            &preview_theme,
            pill_rect,
            &cfg,
            metrics,
            metrics.cpu_pct,
            metrics.mem_pct,
            &mut text_buf,
            None,
            None,
        );
        drop(clip_stage);
        self.label_buf = text_buf;

        page.y += card_h + GROUP_GAP;
    }

    fn live_preview_pill_metrics(&self, state: &AppState) -> PillMetrics {
        if let Some(snap) = &state.latest {
            let mut spark = [0.0f32; 16];
            let mut full = [0.0f32; 60];
            let slice = state.cpu_history.copy_values(&mut full);
            let start = slice.len().saturating_sub(16);
            for (dst, src) in spark.iter_mut().zip(slice[start..].iter()) {
                *dst = *src;
            }
            let mem_pct = if snap.summary.memory_total_bytes > 0 {
                (snap.summary.memory_used_bytes as f64 / snap.summary.memory_total_bytes as f64
                    * 100.0) as f32
            } else {
                0.0
            };
            let gpu_pct = if snap.summary.telemetry_pending || snap.summary.gpu_name.is_empty() {
                None
            } else {
                snap.summary.gpus.first().map(|g| g.utilization_percent)
            };
            PillMetrics {
                cpu_pct: snap.summary.total_cpu_percent,
                mem_pct,
                mem_used_bytes: snap.summary.memory_used_bytes,
                rx_bps: snap.summary.net_rx_bytes_per_sec,
                tx_bps: snap.summary.net_tx_bytes_per_sec,
                gpu_pct,
                npu_pct: snap.summary.npus.first().map(|n| n.utilization_percent),
                disk_pct: Some(snap.summary.disk_active_percent),
                temp_celsius: snap.summary.gpus.first().and_then(|g| g.temp_celsius),
                cpu_spark: spark,
            }
        } else {
            PillMetrics {
                cpu_pct: 23.0,
                mem_pct: 52.0,
                mem_used_bytes: 16_600_000_000,
                rx_bps: 4_400_000,
                tx_bps: 310_000,
                gpu_pct: Some(18.0),
                npu_pct: Some(4.0),
                disk_pct: Some(9.0),
                temp_celsius: Some(54),
                cpu_spark: [
                    18.0, 22.0, 19.0, 26.0, 31.0, 25.0, 28.0, 21.0, 24.0, 29.0, 33.0, 27.0, 24.0,
                    22.0, 25.0, 23.0,
                ],
            }
        }
    }

    fn draw_floating_style_cards(&mut self, page: &mut Rect) {
        self.draw_group_header(page, "浮窗外观形态", None);
        let t = self.theme;
        let cols = if page.w >= 560.0 { 4 } else { 2 };
        let gap = 10.0;
        let card_w = ((page.w - gap * (cols - 1) as f32) / cols as f32).floor();
        let card_h = 116.0;
        let styles = [
            (0u8, "灵动胶囊", "单行流线胶囊 · 内嵌微进度条"),
            (1u8, "精工面板", "双区波形 + 内存环 + 网速底栏"),
            (2u8, "极简微条", "超薄边缘微条 · 底边能量光带"),
            (3u8, "环形仪表", "240° 双环刻度仪表盘"),
        ];

        for (i, (id, title, desc)) in styles.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let cr = Rect::new(
                page.x + col as f32 * (card_w + gap),
                page.y + row as f32 * (card_h + gap),
                card_w,
                card_h,
            );
            let selected = self.floating_pill_style == *id;
            let hovered =
                !self.any_overlay_open() && cr.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.fill_rounded_rect(cr, CARD_RADIUS, &t.panel);
            self.painter.stroke_rounded_rect(
                cr,
                CARD_RADIUS,
                if selected { 1.6 } else { 1.0 },
                if selected {
                    &t.ink
                } else if hovered {
                    &t.border_strong
                } else {
                    &t.border
                },
            );
            #[cfg(test)]
            self.settings_row_bounds.borrow_mut().push(cr);

            // Mini schematic preview box
            let pre = Rect::new(cr.x + 10.0, cr.y + 10.0, cr.w - 20.0, 50.0);
            self.painter.fill_rounded_rect(pre, 6.0, &t.subtle);
            self.draw_style_card_schematic(pre, *id);

            self.painter.draw_text(
                title,
                Rect::new(cr.x + 10.0, cr.y + 68.0, cr.w - 20.0, 18.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                desc,
                Rect::new(cr.x + 10.0, cr.y + 88.0, cr.w - 20.0, 18.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            self.push_hit(cr, UiAction::SetFloatingPillStyle(*id));
        }

        let rows = 4usize.div_ceil(cols);
        page.y += rows as f32 * card_h + (rows.saturating_sub(1)) as f32 * gap + GROUP_GAP;
    }

    fn draw_style_card_schematic(&self, pre: Rect, style: u8) {
        let t = self.theme;
        let cx = pre.x + pre.w * 0.5;
        let cy = pre.y + pre.h * 0.5;
        match style {
            0 => {
                // Capsule pill
                let w = (pre.w * 0.78).min(96.0);
                let h = 18.0;
                let r = Rect::new(cx - w * 0.5, cy - h * 0.5, w, h);
                self.painter.fill_rounded_rect(r, 9.0, &t.panel);
                self.painter
                    .stroke_rounded_rect(r, 9.0, 1.0, &t.border_strong);
                self.painter.fill_circle(r.x + 9.0, cy, 2.5, &t.accent);
                self.painter.fill_rounded_rect(
                    Rect::new(r.x + 16.0, cy - 2.0, (w - 30.0) * 0.45, 4.0),
                    2.0,
                    &t.accent,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(
                        r.x + 16.0 + (w - 30.0) * 0.55,
                        cy - 2.0,
                        (w - 30.0) * 0.35,
                        4.0,
                    ),
                    2.0,
                    &t.text_3,
                );
            }
            1 => {
                // Card panel
                let w = (pre.w * 0.68).min(82.0);
                let h = 34.0;
                let r = Rect::new(cx - w * 0.5, cy - h * 0.5, w, h);
                self.painter.fill_rounded_rect(r, 6.0, &t.panel);
                self.painter
                    .stroke_rounded_rect(r, 6.0, 1.0, &t.border_strong);
                self.painter.draw_line(
                    r.x + 8.0,
                    r.y + 18.0,
                    r.x + 18.0,
                    r.y + 12.0,
                    1.4,
                    &t.accent,
                );
                self.painter.draw_line(
                    r.x + 18.0,
                    r.y + 12.0,
                    r.x + 28.0,
                    r.y + 16.0,
                    1.4,
                    &t.accent,
                );
                self.painter.draw_line(
                    r.x + 28.0,
                    r.y + 16.0,
                    r.x + 38.0,
                    r.y + 9.0,
                    1.4,
                    &t.accent,
                );
                self.painter
                    .stroke_circle(r.x + w - 15.0, r.y + 14.0, 6.5, 1.8, &t.accent);
                self.painter.draw_line(
                    r.x + 6.0,
                    r.y + h - 8.0,
                    r.x + w - 6.0,
                    r.y + h - 8.0,
                    1.0,
                    &t.border,
                );
            }
            2 => {
                // Micro bar
                let w = (pre.w * 0.84).min(104.0);
                let h = 14.0;
                let r = Rect::new(cx - w * 0.5, cy - h * 0.5, w, h);
                self.painter.fill_rounded_rect(r, 4.0, &t.panel);
                self.painter
                    .stroke_rounded_rect(r, 4.0, 1.0, &t.border_strong);
                self.painter.fill_rounded_rect(
                    Rect::new(r.x + 4.0, r.y + h - 3.5, w * 0.55, 2.0),
                    1.0,
                    &t.accent,
                );
            }
            _ => {
                // Ring gauges
                let w = (pre.w * 0.64).min(78.0);
                let h = 34.0;
                let r = Rect::new(cx - w * 0.5, cy - h * 0.5, w, h);
                self.painter.fill_rounded_rect(r, 7.0, &t.panel);
                self.painter
                    .stroke_rounded_rect(r, 7.0, 1.0, &t.border_strong);
                self.painter.draw_arc_gauge(
                    r.x + w * 0.30,
                    cy + 1.0,
                    9.0,
                    2.2,
                    58.0,
                    t.border,
                    t.ink,
                );
                self.painter.draw_arc_gauge(
                    r.x + w * 0.70,
                    cy + 1.0,
                    9.0,
                    2.2,
                    74.0,
                    t.border,
                    t.text_2,
                );
            }
        }
    }

    fn draw_floating_material_metrics_card(&mut self, page: &mut Rect) {
        self.draw_group_header(page, "材质与显示内容", None);
        let t = self.theme;
        let h1 = Self::grouped_row_height(page.w, 240.0);
        let h2 = Self::grouped_row_height(page.w, 224.0);
        let h3 = if page.w < 580.0 { 114.0 } else { 86.0 };
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, h1 + h2 + h3);

        let mut ry = card.y;
        // Row 1: Surface material
        let c1 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h1,
            false,
            "表面材质",
            "自定义浮窗容器背景质感与通透度",
            (240.0, 30.0),
        );
        self.draw_segmented_control(
            c1,
            &[
                (
                    "跟随主题",
                    self.floating_pill_surface == PillSurface::FollowTheme,
                    UiAction::SetFloatingPillSurface(PillSurface::FollowTheme),
                ),
                (
                    "磨砂通透",
                    self.floating_pill_surface == PillSurface::Frosted,
                    UiAction::SetFloatingPillSurface(PillSurface::Frosted),
                ),
                (
                    "极夜碳黑",
                    self.floating_pill_surface == PillSurface::CarbonDark,
                    UiAction::SetFloatingPillSurface(PillSurface::CarbonDark),
                ),
            ],
        );
        ry += h1;

        // Row 2: Opacity interactive slider
        let c2 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h2,
            true,
            "浮窗不透明度",
            "调节悬浮窗在桌面上的视觉权重（40% - 100%）",
            (224.0, 28.0),
        );
        let pct_w = 40.0;
        let track_r = Rect::new(c2.x, c2.y + 11.0, (c2.w - pct_w - 8.0).max(60.0), 6.0);
        self.painter.fill_rounded_rect(track_r, 3.0, &t.border);
        let frac =
            ((self.floating_pill_opacity.clamp(40, 100) as f32 - 40.0) / 60.0).clamp(0.0, 1.0);
        let fill_w = (track_r.w * frac).max(6.0);
        self.painter.fill_rounded_rect(
            Rect::new(track_r.x, track_r.y, fill_w, track_r.h),
            3.0,
            &t.ink,
        );
        let thumb_cx = track_r.x + track_r.w * frac;
        let thumb_cy = track_r.y + track_r.h * 0.5;
        self.painter.fill_circle(thumb_cx, thumb_cy, 7.0, &t.panel);
        self.painter
            .stroke_circle(thumb_cx, thumb_cy, 7.0, 1.8, &t.ink);

        // 7 non-overlapping clickable stops across the slider track
        let seg_w = track_r.w / OPACITY_STOPS.len() as f32;
        for (i, &op) in OPACITY_STOPS.iter().enumerate() {
            let hr = Rect::new(track_r.x + i as f32 * seg_w, c2.y, seg_w, c2.h);
            self.push_hit(hr, UiAction::SetFloatingPillOpacity(op));
        }

        let mut buf = std::mem::take(&mut self.label_buf);
        buf.clear();
        let _ = write!(&mut buf, "{}%", self.floating_pill_opacity);
        self.painter.draw_text(
            &buf,
            Rect::new(c2.x + c2.w - pct_w, c2.y, pct_w, c2.h),
            FontStyle::SmallMono,
            TextAlign::Right,
            &t.text_1,
        );
        self.label_buf = buf;
        ry += h2;

        // Row 3: Metric pills
        self.painter.draw_line(
            card.x + ROW_PAD_X,
            ry + 0.5,
            card.x + card.w - ROW_PAD_X,
            ry + 0.5,
            1.0,
            &t.border,
        );
        self.painter.draw_text(
            "浮窗展示指标",
            Rect::new(
                card.x + ROW_PAD_X,
                ry + 12.0,
                card.w - ROW_PAD_X * 2.0,
                20.0,
            ),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        let chips: [(&str, bool, UiAction, f32); 7] = [
            (
                "CPU",
                self.floating_pill_metrics.has(METRIC_CPU),
                UiAction::ToggleFloatingPillMetric(METRIC_CPU),
                52.0,
            ),
            (
                "内存",
                self.floating_pill_metrics.has(METRIC_MEM),
                UiAction::ToggleFloatingPillMetric(METRIC_MEM),
                52.0,
            ),
            (
                "网速",
                self.floating_pill_metrics.has(METRIC_NET),
                UiAction::ToggleFloatingPillMetric(METRIC_NET),
                52.0,
            ),
            (
                "GPU",
                self.floating_pill_metrics.has(METRIC_GPU),
                UiAction::ToggleFloatingPillMetric(METRIC_GPU),
                52.0,
            ),
            (
                "NPU",
                self.floating_pill_metrics.has(METRIC_NPU),
                UiAction::ToggleFloatingPillMetric(METRIC_NPU),
                52.0,
            ),
            (
                "温度",
                self.floating_pill_metrics.has(METRIC_TEMP),
                UiAction::ToggleFloatingPillMetric(METRIC_TEMP),
                52.0,
            ),
            (
                "波形与进度条",
                self.floating_pill_show_bars,
                UiAction::ToggleFloatingPillShowBars,
                96.0,
            ),
        ];
        self.draw_chip_row(
            card.x + ROW_PAD_X,
            ry + 40.0,
            card.w - ROW_PAD_X * 2.0,
            &chips,
        );

        page.y += h1 + h2 + h3 + GROUP_GAP;
    }

    fn draw_floating_interaction_card(&mut self, page: &mut Rect) {
        self.draw_group_header(page, "交互与防误触", None);
        let h1 = Self::grouped_row_height(page.w, 240.0);
        let h2 = Self::grouped_row_height(page.w, 34.0);
        let h3 = Self::grouped_row_height(page.w, 34.0);
        let h4 = Self::grouped_row_height(page.w, 34.0);
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, h1 + h2 + h3 + h4);

        let mut ry = card.y;
        let c1 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h1,
            false,
            "双击浮窗执行动作",
            "自定义双击桌面浮窗时的快捷响应",
            (240.0, 30.0),
        );
        self.draw_segmented_control(
            c1,
            &[
                (
                    "打开主窗口",
                    self.floating_pill_dblclick == PillDoubleClickAction::OpenMain,
                    UiAction::SetFloatingPillDblClick(PillDoubleClickAction::OpenMain),
                ),
                (
                    "一键清理",
                    self.floating_pill_dblclick == PillDoubleClickAction::CleanMemory,
                    UiAction::SetFloatingPillDblClick(PillDoubleClickAction::CleanMemory),
                ),
                (
                    "切换样式",
                    self.floating_pill_dblclick == PillDoubleClickAction::CycleStyle,
                    UiAction::SetFloatingPillDblClick(PillDoubleClickAction::CycleStyle),
                ),
            ],
        );
        ry += h1;

        let c2 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h2,
            true,
            "锁定浮窗位置",
            "禁止鼠标拖动浮窗，避免日常操作误移位",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c2,
            self.floating_pill_locked,
            UiAction::ToggleFloatingPillLocked,
        );
        ry += h2;

        let c3 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h3,
            true,
            "屏幕边缘磁吸贴边",
            "拖动靠近显示器四边时自动吸附对齐",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c3,
            self.floating_pill_snap_edge,
            UiAction::ToggleFloatingPillSnapEdge,
        );
        ry += h3;

        let c4 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h4,
            true,
            "鼠标穿透模式",
            "点击直接穿透到下方窗口；按住 Alt 键可临时拖动或操作",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c4,
            self.pill_click_through,
            UiAction::TogglePillClickThrough,
        );

        page.y += h1 + h2 + h3 + h4 + GROUP_GAP;
    }

    fn draw_chip_row(
        &mut self,
        x0: f32,
        y0: f32,
        max_w: f32,
        chips: &[(&str, bool, UiAction, f32)],
    ) {
        let t = self.theme;
        let mut x = x0;
        let mut y = y0;
        let h = 28.0;
        let gap = 8.0;
        for (label, active, action, w) in chips {
            let cw = (*w).min(max_w);
            if x > x0 && x + cw > x0 + max_w + 0.5 {
                x = x0;
                y += h + 6.0;
            }
            let r = Rect::new(x, y, cw, h);
            let hovered =
                !self.any_overlay_open() && r.contains(self.hover_pos.0, self.hover_pos.1);
            let bg = if *active {
                t.panel
            } else if hovered {
                t.nav_active
            } else {
                t.subtle
            };
            let border = if *active {
                t.ink
            } else if hovered {
                t.border_strong
            } else {
                t.border
            };
            let fg = if *active { t.text_1 } else { t.text_3 };
            self.painter.fill_rounded_rect(r, 14.0, &bg);
            self.painter
                .stroke_rounded_rect(r, 14.0, if *active { 1.25 } else { 1.0 }, &border);
            self.painter.draw_text(
                label,
                r,
                if *active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Small
                },
                TextAlign::Center,
                &fg,
            );
            self.push_hit(r, action.clone());
            x += cw + gap;
        }
    }

    // =========================================================================
    // Page 2: 状态栏与托盘 (Screenshot 7)
    // =========================================================================

    fn draw_taskbar_tray_page(&mut self, page: &mut Rect, state: &AppState) {
        self.draw_group_header(
            page,
            "任务栏状态栏",
            Some("与桌面浮窗完全解耦 · 可独立开启或同时使用"),
        );
        let t = self.theme;
        let h1 = Self::grouped_row_height(page.w, 34.0);
        let h2 = Self::grouped_row_height(page.w, 240.0);
        let h3 = Self::grouped_row_height(page.w, 174.0);
        let h4 = if page.w < 580.0 { 114.0 } else { 86.0 };
        let h5 = Self::grouped_row_height(page.w, 34.0);
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, h1 + h2 + h3 + h4 + h5);

        let mut ry = card.y;
        let c1 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h1,
            false,
            "启用任务栏状态栏",
            "在 Windows 任务栏空闲区域常驻轻量硬件读数",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c1,
            self.taskbar_display_enabled,
            UiAction::ToggleTaskbarDisplay,
        );
        ry += h1;

        let c2 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h2,
            true,
            "排版模式",
            "控制任务栏状态栏的信息密度与分区排布",
            (240.0, 30.0),
        );
        self.draw_segmented_control(
            c2,
            &[
                (
                    "紧凑单行",
                    self.taskbar_layout_mode == TaskbarLayoutMode::CompactSingle,
                    UiAction::SetTaskbarLayoutMode(TaskbarLayoutMode::CompactSingle),
                ),
                (
                    "双行微排",
                    self.taskbar_layout_mode == TaskbarLayoutMode::DualRow,
                    UiAction::SetTaskbarLayoutMode(TaskbarLayoutMode::DualRow),
                ),
                (
                    "分区双段",
                    self.taskbar_layout_mode == TaskbarLayoutMode::SplitDual,
                    UiAction::SetTaskbarLayoutMode(TaskbarLayoutMode::SplitDual),
                ),
            ],
        );
        ry += h2;

        let c3 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h3,
            true,
            "停靠对齐方式",
            "选择状态栏在任务栏中的优先停靠位置",
            (174.0, 30.0),
        );
        self.draw_segmented_control(
            c3,
            &[
                (
                    "靠左",
                    self.taskbar_display_side == 0,
                    UiAction::SetTaskbarDisplaySide(0),
                ),
                (
                    "居中",
                    self.taskbar_display_side == 1,
                    UiAction::SetTaskbarDisplaySide(1),
                ),
                (
                    "靠右",
                    self.taskbar_display_side == 2,
                    UiAction::SetTaskbarDisplaySide(2),
                ),
            ],
        );
        ry += h3;

        // Row 4: Live-value taskbar metric pills (zero alloc via label_buf slices)
        self.painter.draw_line(
            card.x + ROW_PAD_X,
            ry + 0.5,
            card.x + card.w - ROW_PAD_X,
            ry + 0.5,
            1.0,
            &t.border,
        );
        self.painter.draw_text(
            "状态栏独立指标",
            Rect::new(
                card.x + ROW_PAD_X,
                ry + 12.0,
                card.w - ROW_PAD_X * 2.0,
                20.0,
            ),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );
        let metrics = self.live_preview_pill_metrics(state);
        let mut buf = std::mem::take(&mut self.label_buf);
        buf.clear();
        let cpu_start = buf.len();
        let _ = write!(&mut buf, "CPU {:.0}%", metrics.cpu_pct);
        let cpu_end = buf.len();
        let mem_start = buf.len();
        let _ = write!(&mut buf, "内存 {:.0}%", metrics.mem_pct);
        let mem_end = buf.len();
        let gpu_start = buf.len();
        let _ = write!(&mut buf, "GPU {:.0}%", metrics.gpu_pct.unwrap_or(0.0));
        let gpu_end = buf.len();
        let disk_start = buf.len();
        let _ = write!(&mut buf, "磁盘 {:.0}%", metrics.disk_pct.unwrap_or(0.0));
        let disk_end = buf.len();

        let tb_chips: [(&str, bool, UiAction, f32); 5] = [
            (
                &buf[cpu_start..cpu_end],
                self.taskbar_display_metrics.has(METRIC_CPU),
                UiAction::ToggleTaskbarDisplayMetric(METRIC_CPU),
                82.0,
            ),
            (
                &buf[mem_start..mem_end],
                self.taskbar_display_metrics.has(METRIC_MEM),
                UiAction::ToggleTaskbarDisplayMetric(METRIC_MEM),
                82.0,
            ),
            (
                "实时网速",
                self.taskbar_display_metrics.has(METRIC_NET),
                UiAction::ToggleTaskbarDisplayMetric(METRIC_NET),
                76.0,
            ),
            (
                &buf[gpu_start..gpu_end],
                self.taskbar_display_metrics.has(METRIC_GPU),
                UiAction::ToggleTaskbarDisplayMetric(METRIC_GPU),
                82.0,
            ),
            (
                &buf[disk_start..disk_end],
                self.taskbar_display_metrics.has(METRIC_DISK),
                UiAction::ToggleTaskbarDisplayMetric(METRIC_DISK),
                82.0,
            ),
        ];
        self.draw_chip_row(
            card.x + ROW_PAD_X,
            ry + 40.0,
            card.w - ROW_PAD_X * 2.0,
            &tb_chips,
        );
        self.label_buf = buf;
        ry += h4;

        let c5 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h5,
            true,
            "在状态栏右侧显示托盘图标预览",
            "在任务栏状态栏末端附带微型动态指标图标",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c5,
            self.taskbar_show_tray_preview,
            UiAction::ToggleTaskbarShowTrayPreview,
        );
        page.y += h1 + h2 + h3 + h4 + h5 + GROUP_GAP;

        // System tray dynamic icon 4 cards
        self.draw_group_header(page, "系统托盘动态图标", Some("Windows 通知区域实时渲染"));
        let cols = if page.w >= 540.0 { 4 } else { 2 };
        let gap = 10.0;
        let card_w = ((page.w - gap * (cols - 1) as f32) / cols as f32).floor();
        let card_h = 84.0;
        let tray_styles = [
            (TrayIconStyle::AppIcon, "应用图标", "经典品牌微标"),
            (TrayIconStyle::Sparkline, "实时走势", "CPU 曲线微图"),
            (TrayIconStyle::Bar, "占比柱", "CPU / 内存双柱"),
            (TrayIconStyle::Number, "数字", "CPU 百分比读数"),
        ];
        for (i, (style, title, desc)) in tray_styles.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let cr = Rect::new(
                page.x + col as f32 * (card_w + gap),
                page.y + row as f32 * (card_h + gap),
                card_w,
                card_h,
            );
            let selected = self.tray_icon_style == *style;
            let hovered =
                !self.any_overlay_open() && cr.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.fill_rounded_rect(cr, CARD_RADIUS, &t.panel);
            self.painter.stroke_rounded_rect(
                cr,
                CARD_RADIUS,
                if selected { 1.6 } else { 1.0 },
                if selected {
                    &t.ink
                } else if hovered {
                    &t.border_strong
                } else {
                    &t.border
                },
            );
            #[cfg(test)]
            self.settings_row_bounds.borrow_mut().push(cr);

            let icon_box = Rect::new(cr.x + 12.0, cr.y + 12.0, 26.0, 26.0);
            if *style == TrayIconStyle::Number {
                self.painter
                    .fill_rounded_rect(icon_box, 6.0, &rgb(0x18, 0x18, 0x1B));
            } else {
                self.painter.fill_rounded_rect(icon_box, 6.0, &t.subtle);
                self.painter
                    .stroke_rounded_rect(icon_box, 6.0, 1.0, &t.border);
            }
            self.draw_tray_style_mini_icon(icon_box, *style);

            if selected {
                self.draw_checkmark(cr.x + cr.w - 16.0, cr.y + 24.0, &t.ink);
            }
            self.painter.draw_text(
                title,
                Rect::new(cr.x + 12.0, cr.y + 44.0, cr.w - 24.0, 18.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                desc,
                Rect::new(cr.x + 12.0, cr.y + 62.0, cr.w - 24.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            self.push_hit(cr, UiAction::SetTrayIconStyle(*style));
        }
        let rows = 4usize.div_ceil(cols);
        page.y += rows as f32 * card_h + (rows.saturating_sub(1)) as f32 * gap + GROUP_GAP;
    }

    fn draw_tray_style_mini_icon(&self, r: Rect, style: TrayIconStyle) {
        let t = self.theme;
        let white = rgb(0xF8, 0xFA, 0xFC);
        let dark = t.ink;
        let muted = t.text_2;
        match style {
            TrayIconStyle::AppIcon => {
                // Classic Velt four-bar pulse wave mark
                let heights = [5.0, 12.0, 8.0, 4.0];
                let x0 = r.x + 6.5;
                let cy = r.y + r.h * 0.5;
                for (i, h) in heights.into_iter().enumerate() {
                    self.painter.fill_rounded_rect(
                        Rect::new(x0 + i as f32 * 3.6, cy - h * 0.5, 2.2, h),
                        1.1,
                        &dark,
                    );
                }
            }
            TrayIconStyle::Sparkline => {
                self.painter
                    .draw_line(r.x + 4.5, r.y + 18.0, r.x + 9.5, r.y + 12.0, 1.6, &dark);
                self.painter
                    .draw_line(r.x + 9.5, r.y + 12.0, r.x + 14.5, r.y + 15.5, 1.6, &dark);
                self.painter
                    .draw_line(r.x + 14.5, r.y + 15.5, r.x + 21.0, r.y + 8.0, 1.6, &dark);
            }
            TrayIconStyle::Bar => {
                self.painter.fill_rounded_rect(
                    Rect::new(r.x + 6.5, r.y + 11.0, 5.0, 10.0),
                    1.5,
                    &dark,
                );
                self.painter.fill_rounded_rect(
                    Rect::new(r.x + 14.5, r.y + 7.0, 5.0, 14.0),
                    1.5,
                    &muted,
                );
            }
            TrayIconStyle::Number => {
                self.painter
                    .draw_text("23", r, FontStyle::SmallMono, TextAlign::Center, &white);
            }
        }
    }

    // =========================================================================
    // Page 3: 监控与自动化 (Screenshots 8 & 9)
    // =========================================================================

    fn draw_monitoring_page(&mut self, page: &mut Rect) {
        self.draw_monitoring_presets(page);
        self.draw_monitoring_sampling_card(page);
        self.draw_monitoring_fullscreen_card(page);
        self.draw_watchdog_rules_card(page);
        if self.leak_detection_enabled && !self.leak_ignored_processes.is_empty() {
            self.draw_ignored_process_settings(page);
        }
    }

    fn draw_monitoring_presets(&mut self, page: &mut Rect) {
        self.draw_group_header(
            page,
            "场景方案一键配置",
            Some("保留当前主题配色，仅调整采样与避让策略"),
        );
        let t = self.theme;
        let cols = if page.w >= 540.0 { 3 } else { 1 };
        let gap = 10.0;
        let card_w = if cols == 3 {
            ((page.w - gap * 2.0) / 3.0).floor()
        } else {
            page.w
        };
        let card_h = 84.0;
        let active_preset = if self.sample_interval_ms == 500 && self.cpu_alert_threshold == 70 {
            Some(1u8)
        } else if self.sample_interval_ms == 2000 && !self.leak_detection_enabled {
            Some(2u8)
        } else if self.sample_interval_ms == 1000 && self.cpu_alert_threshold == 85 {
            Some(0u8)
        } else {
            None
        };
        let presets = [
            (0u8, "平衡办公", "1.0s 节拍 · 85% 告警 · 全屏自动避让"),
            (1u8, "开发者深度监控", "0.5s 高频 · 70% 敏感告警 · 保持常显"),
            (2u8, "游戏免打扰", "2.0s 节能 · 全屏隐藏浮窗并静默提醒"),
        ];

        for (i, (id, title, desc)) in presets.iter().enumerate() {
            let cx = if cols == 3 {
                page.x + i as f32 * (card_w + gap)
            } else {
                page.x
            };
            let cy = if cols == 3 {
                page.y
            } else {
                page.y + i as f32 * (card_h + 8.0)
            };
            let cr = Rect::new(cx, cy, card_w, card_h);
            let selected = active_preset == Some(*id);
            let hovered =
                !self.any_overlay_open() && cr.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.fill_rounded_rect(cr, CARD_RADIUS, &t.panel);
            self.painter.stroke_rounded_rect(
                cr,
                CARD_RADIUS,
                if selected { 1.6 } else { 1.0 },
                if selected {
                    &t.ink
                } else if hovered {
                    &t.border_strong
                } else {
                    &t.border
                },
            );
            #[cfg(test)]
            self.settings_row_bounds.borrow_mut().push(cr);

            self.draw_preset_icon(cr.x + 14.0, cr.y + 17.0, *id, &t.text_1);
            self.painter.draw_text(
                title,
                Rect::new(cr.x + 33.0, cr.y + 14.0, cr.w - 54.0, 20.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                &t.text_1,
            );
            self.painter.draw_text(
                desc,
                Rect::new(cr.x + 14.0, cr.y + 38.0, cr.w - 28.0, 34.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_3,
            );
            if selected {
                self.draw_checkmark(cr.x + cr.w - 18.0, cr.y + 24.0, &t.ink);
            }
            self.push_hit(cr, UiAction::ApplyMonitorPreset(*id));
        }

        page.y += if cols == 3 {
            card_h + GROUP_GAP
        } else {
            3.0 * card_h + 16.0 + GROUP_GAP
        };
    }

    fn draw_preset_icon(&self, x: f32, y: f32, preset_id: u8, color: &D2D1_COLOR_F) {
        match preset_id {
            0 => {
                // Lightning bolt (平衡办公)
                self.painter
                    .draw_line(x + 8.0, y + 1.0, x + 3.0, y + 7.5, 1.35, color);
                self.painter
                    .draw_line(x + 3.0, y + 7.5, x + 7.5, y + 7.5, 1.35, color);
                self.painter
                    .draw_line(x + 7.5, y + 7.5, x + 5.0, y + 13.5, 1.35, color);
                self.painter
                    .draw_line(x + 5.0, y + 13.5, x + 11.0, y + 6.5, 1.35, color);
                self.painter
                    .draw_line(x + 11.0, y + 6.5, x + 6.8, y + 6.5, 1.35, color);
            }
            1 => {
                // Terminal prompt >_ (开发者深度监控)
                self.painter
                    .draw_line(x + 2.0, y + 3.5, x + 6.0, y + 7.0, 1.4, color);
                self.painter
                    .draw_line(x + 6.0, y + 7.0, x + 2.0, y + 10.5, 1.4, color);
                self.painter
                    .draw_line(x + 7.5, y + 11.0, x + 12.5, y + 11.0, 1.4, color);
            }
            _ => {
                // Gamepad (游戏免打扰)
                self.painter.stroke_rounded_rect(
                    Rect::new(x + 1.0, y + 3.0, 12.0, 8.0),
                    3.0,
                    1.25,
                    color,
                );
                // D-pad on left
                self.painter
                    .draw_line(x + 3.5, y + 7.0, x + 6.5, y + 7.0, 1.2, color);
                self.painter
                    .draw_line(x + 5.0, y + 5.5, x + 5.0, y + 8.5, 1.2, color);
                // Action buttons on right
                self.painter.fill_circle(x + 9.2, y + 6.2, 0.9, color);
                self.painter.fill_circle(x + 10.8, y + 7.8, 0.9, color);
            }
        }
    }

    fn draw_monitoring_sampling_card(&mut self, page: &mut Rect) {
        self.draw_group_header(page, "采样引擎与告警红线", None);
        let h1 = Self::grouped_row_height(page.w, 192.0);
        let h2 = Self::grouped_row_height(page.w, 34.0);
        let h3 = Self::grouped_row_height(page.w, 34.0);
        let h4 = Self::grouped_row_height(page.w, 174.0);
        let h5 = Self::grouped_row_height(page.w, 174.0);
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, h1 + h2 + h3 + h4 + h5);

        let mut ry = card.y;
        let c1 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h1,
            false,
            "遥测刷新节拍",
            "控制主界面、图表与浮窗的数据采集频率",
            (192.0, 30.0),
        );
        self.draw_segmented_control(
            c1,
            &[
                (
                    "0.5 秒",
                    self.sample_interval_ms == 500,
                    UiAction::SetSampleInterval(500),
                ),
                (
                    "1.0 秒",
                    self.sample_interval_ms == 1000,
                    UiAction::SetSampleInterval(1000),
                ),
                (
                    "2.0 秒",
                    self.sample_interval_ms == 2000,
                    UiAction::SetSampleInterval(2000),
                ),
            ],
        );
        ry += h1;

        let c2 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h2,
            true,
            "CPU 口径计入频率变化 (Processor Utility)",
            "与 Windows 任务管理器保持一致的动态睿频占用率计算",
            (32.0, 18.0),
        );
        self.draw_pill_switch(c2, self.cpu_use_utility, UiAction::ToggleCpuUseUtility);
        ry += h2;

        let c3 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h3,
            true,
            "实时资源异常检测",
            "后台识别内存持续泄漏、句柄暴涨与无响应进程",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c3,
            self.leak_detection_enabled,
            UiAction::ToggleLeakDetection,
        );
        ry += h3;

        let c4 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h4,
            true,
            "CPU 持续高负载告警阈值",
            "单进程或整机持续高于阈值时触发高亮提醒",
            (174.0, 30.0),
        );
        self.draw_segmented_control(
            c4,
            &[
                (
                    "70%",
                    self.cpu_alert_threshold == 70,
                    UiAction::SetCpuAlertThreshold(70),
                ),
                (
                    "85%",
                    self.cpu_alert_threshold == 85,
                    UiAction::SetCpuAlertThreshold(85),
                ),
                (
                    "95%",
                    self.cpu_alert_threshold == 95,
                    UiAction::SetCpuAlertThreshold(95),
                ),
            ],
        );
        ry += h4;

        let c5 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h5,
            true,
            "物理内存占用告警阈值",
            "物理内存占用突破红线时触发状态警示",
            (174.0, 30.0),
        );
        self.draw_segmented_control(
            c5,
            &[
                (
                    "75%",
                    self.mem_alert_threshold == 75,
                    UiAction::SetMemAlertThreshold(75),
                ),
                (
                    "85%",
                    self.mem_alert_threshold == 85,
                    UiAction::SetMemAlertThreshold(85),
                ),
                (
                    "90%",
                    self.mem_alert_threshold == 90,
                    UiAction::SetMemAlertThreshold(90),
                ),
            ],
        );

        page.y += h1 + h2 + h3 + h4 + h5 + GROUP_GAP;
    }

    fn draw_monitoring_fullscreen_card(&mut self, page: &mut Rect) {
        self.draw_group_header(
            page,
            "全屏与游戏自动避让",
            Some("检测到独占/无边框全屏应用时自动生效"),
        );
        let h1 = Self::grouped_row_height(page.w, 34.0);
        let h2 = Self::grouped_row_height(page.w, 34.0);
        let h3 = Self::grouped_row_height(page.w, 34.0);
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, h1 + h2 + h3);

        let mut ry = card.y;
        let c1 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h1,
            false,
            "全屏时自动隐藏桌面浮窗",
            "避免游戏或全屏播放视频时遮挡画面",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c1,
            self.floating_pill_auto_hide_fullscreen,
            UiAction::ToggleFloatingPillAutoHide,
        );
        ry += h1;

        let c2 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h2,
            true,
            "全屏时自动降频采样",
            "全屏期间自动将采样节拍降至 2.0 秒以减少 CPU 唤醒",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c2,
            self.fullscreen_throttle_sampling,
            UiAction::ToggleFullscreenThrottleSampling,
        );
        ry += h2;

        let c3 = self.draw_grouped_row(
            card.x,
            ry,
            card.w,
            h3,
            true,
            "全屏时静默非紧急异常提醒",
            "全屏期间暂不弹出非紧急进程异常通知卡片",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c3,
            self.fullscreen_silence_alerts,
            UiAction::ToggleFullscreenSilenceAlerts,
        );

        page.y += h1 + h2 + h3 + GROUP_GAP;
    }

    #[inline(never)]
    fn draw_watchdog_rules_card(&mut self, page: &mut Rect) {
        let t = self.theme;
        let active_count = self.rules.iter().filter(|r| r.enabled).count();
        let mut hint_buf = std::mem::take(&mut self.label_buf);
        hint_buf.clear();
        let _ = write!(&mut hint_buf, "{active_count} 条生效中");
        self.draw_group_header(page, "进程看门狗规则 (Watchdog)", Some(&hint_buf));
        self.label_buf = hint_buf;

        let (px, y, pw) = (page.x, page.y, page.w);
        let body = self.list_scroll.viewport;
        let row_h = if pw < 540.0 { 66.0 } else { 48.0 };
        let rule_rows_h = (self.rules.len() as f32 * row_h).max(row_h);
        let add_bar_stacked = pw < 480.0;
        let memory_rule = self.rule_action_idx % 3 == 2;
        let base_bar_h = if add_bar_stacked { 92.0 } else { 58.0 };
        let add_bar_h = base_bar_h + if memory_rule { 44.0 } else { 0.0 };
        let card_h = add_bar_h + rule_rows_h;
        self.draw_grouped_card_shell(px, y, pw, card_h);

        let add_bar = Rect::new(px, y, pw, add_bar_h);
        let act_w = 156.0;
        let add_w = 92.0;
        let inp_r = if add_bar_stacked {
            Rect::new(
                add_bar.x + ROW_PAD_X,
                add_bar.y + 12.0,
                pw - ROW_PAD_X * 2.0,
                30.0,
            )
        } else {
            Rect::new(
                add_bar.x + ROW_PAD_X,
                add_bar.y + 14.0,
                (pw - ROW_PAD_X * 2.0 - act_w - add_w - 16.0).max(80.0),
                30.0,
            )
        };
        let rule_focused = self.is_input_focused(FocusedInput::RuleInput);
        let rule_txt = std::mem::take(&mut self.rule_input);
        self.draw_text_input(TextInputSpec {
            rect: inp_r,
            text: &rule_txt,
            placeholder: "进程名，例如 chrome.exe",
            font: FontStyle::SmallMono,
            radius: 7.0,
            bg: t.subtle,
            border: if rule_focused { t.ink } else { t.border },
            pad_left: 10.0,
            pad_right: 10.0,
            focused: rule_focused,
            alpha: 1.0,
            focus_action: Some(UiAction::FocusRuleInput),
            clear_action: None,
        });
        self.rule_input = rule_txt;

        let act_label = match self.rule_action_idx % 3 {
            0 => "开启 EcoQoS 效率模式",
            1 => "优先级: 低于正常",
            _ => "内存超限告警",
        };
        let (act_btn, add_btn) = if add_bar_stacked {
            let ab = Rect::new(add_bar.x + ROW_PAD_X, add_bar.y + 50.0, act_w, 30.0);
            let db = Rect::new(
                add_bar.x + pw - ROW_PAD_X - add_w,
                add_bar.y + 50.0,
                add_w,
                30.0,
            );
            (ab, db)
        } else {
            let ab = Rect::new(inp_r.x + inp_r.w + 8.0, add_bar.y + 14.0, act_w, 30.0);
            let db = Rect::new(ab.x + ab.w + 8.0, add_bar.y + 14.0, add_w, 30.0);
            (ab, db)
        };
        let act_hov =
            !self.any_overlay_open() && act_btn.contains(self.hover_pos.0, self.hover_pos.1);
        self.painter.fill_rounded_rect(
            act_btn,
            7.0,
            if act_hov { &t.nav_active } else { &t.panel },
        );
        self.painter.stroke_rounded_rect(
            act_btn,
            7.0,
            1.0,
            if act_hov { &t.border_strong } else { &t.border },
        );
        self.painter.draw_text(
            act_label,
            Rect::new(act_btn.x + 10.0, act_btn.y, act_btn.w - 28.0, act_btn.h),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_1,
        );
        // Downward dropdown chevron
        let chx = act_btn.x + act_btn.w - 14.0;
        let chy = act_btn.y + act_btn.h * 0.5 - 1.5;
        self.painter
            .draw_line(chx - 3.5, chy, chx, chy + 3.5, 1.3, &t.text_3);
        self.painter
            .draw_line(chx, chy + 3.5, chx + 3.5, chy, 1.3, &t.text_3);
        self.push_hit(act_btn, UiAction::CycleRuleAction);
        // Solid dark "+ 添加规则" button
        self.painter.fill_rounded_rect(add_btn, 7.0, &t.ink);
        self.painter.draw_text(
            "+ 添加规则",
            add_btn,
            FontStyle::Small,
            TextAlign::Center,
            &t.panel,
        );
        self.push_hit(add_btn, UiAction::AddRule);

        if memory_rule {
            let input_w = (pw - 140.0).min(160.0);
            let input = Rect::new(px + pw - ROW_PAD_X - input_w, y + base_bar_h, input_w, 30.0);
            let focused = self.is_input_focused(FocusedInput::RuleMemory);
            self.painter.draw_text(
                "内存阈值 (MB)",
                Rect::new(px + ROW_PAD_X, input.y, 104.0, 30.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_2,
            );
            let rule_mem_txt = std::mem::take(&mut self.rule_memory_input);
            self.draw_text_input(TextInputSpec {
                rect: input,
                text: &rule_mem_txt,
                placeholder: "例如 2048",
                font: FontStyle::SmallMono,
                radius: 7.0,
                bg: t.subtle,
                border: if focused { t.ink } else { t.border },
                pad_left: 10.0,
                pad_right: 10.0,
                focused,
                alpha: 1.0,
                focus_action: Some(UiAction::FocusRuleMemory),
                clear_action: None,
            });
            self.rule_memory_input = rule_mem_txt;
        }

        self.painter.draw_line(
            px,
            y + add_bar_h + 0.5,
            px + pw,
            y + add_bar_h + 0.5,
            1.0,
            &t.border,
        );

        let mut label_buf = std::mem::take(&mut self.label_buf);
        let mut ry = y + add_bar_h;
        if self.rules.is_empty() {
            widgets::draw_empty_state(
                &self.painter,
                &t,
                Rect::new(px, ry, pw, row_h),
                "暂无看门狗规则，添加后自动对匹配进程生效",
                None,
                None,
            );
        } else {
            let rules = std::mem::take(&mut self.rules);
            let rows_y = ry;
            let first = ((body.y - rows_y) / row_h).floor().max(0.0) as usize;
            let count = (body.h / row_h).ceil().max(0.0) as usize + 2;
            for (idx, rule) in rules.iter().enumerate().skip(first).take(count) {
                ry = rows_y + idx as f32 * row_h;
                if ry + row_h >= body.y && ry <= body.y + body.h {
                    if idx > 0 {
                        self.painter.draw_line(
                            px + ROW_PAD_X,
                            ry + 0.5,
                            px + pw - ROW_PAD_X,
                            ry + 0.5,
                            1.0,
                            &t.border,
                        );
                    }
                    self.painter.draw_text(
                        &rule.process_pattern,
                        Rect::new(
                            px + ROW_PAD_X,
                            ry,
                            if pw < 540.0 { pw - 116.0 } else { 190.0 },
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
                                "开启 EcoQoS 效率模式"
                            } else {
                                "关闭 EcoQoS 效率模式"
                            });
                        }
                        action => action.write_label(&mut label_buf),
                    }
                    self.painter.draw_text(
                        &label_buf,
                        if pw < 540.0 {
                            Rect::new(px + ROW_PAD_X, ry + 30.0, pw - 116.0, 30.0)
                        } else {
                            Rect::new(px + 210.0, ry, pw - 310.0, row_h)
                        },
                        FontStyle::Small,
                        TextAlign::Left,
                        &t.text_2,
                    );
                    self.draw_pill_switch(
                        Rect::new(px + pw - 86.0, ry + (row_h - 18.0) * 0.5, 32.0, 18.0),
                        rule.enabled,
                        UiAction::ToggleRule(idx),
                    );
                    let del_r = Rect::new(px + pw - 44.0, ry + (row_h - 28.0) * 0.5, 28.0, 28.0);
                    let del_hov = !self.any_overlay_open()
                        && del_r.contains(self.hover_pos.0, self.hover_pos.1);
                    if del_hov {
                        self.painter
                            .fill_rounded_rect(del_r, 6.0, &rgba(0xEF, 0x44, 0x44, 0.12));
                    }
                    self.draw_trash_icon(del_r, if del_hov { &t.danger } else { &t.text_3 });
                    self.push_hit(del_r, UiAction::DeleteRule(idx));
                }
            }
            self.rules = rules;
        }
        self.label_buf = label_buf;
        page.y += card_h + GROUP_GAP;
    }

    #[inline(never)]
    fn draw_ignored_process_settings(&mut self, page: &mut Rect) {
        self.draw_group_header(page, "已忽略的异常进程", None);
        let t = self.theme;
        let row_h = 44.0;
        let hdr_h = 46.0;
        let card_h = hdr_h + self.leak_ignored_processes.len() as f32 * row_h;
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, card_h);

        self.painter.draw_text(
            "这些进程不会再触发异常检测告警",
            Rect::new(card.x + ROW_PAD_X, card.y, card.w - 130.0, hdr_h),
            FontStyle::Small,
            TextAlign::Left,
            &t.text_2,
        );
        self.draw_outline_btn(
            Rect::new(card.x + card.w - ROW_PAD_X - 88.0, card.y + 9.0, 88.0, 28.0),
            "恢复全部",
            false,
            false,
            UiAction::RestoreAllLeakIgnored,
        );

        let body = self.list_scroll.viewport;
        let ignored = std::mem::take(&mut self.leak_ignored_processes);
        let rows_y = card.y + hdr_h;
        let first = ((body.y - rows_y) / row_h).floor().max(0.0) as usize;
        let count = (body.h / row_h).ceil().max(0.0) as usize + 2;
        for (idx, name) in ignored.iter().enumerate().skip(first).take(count) {
            let ry = rows_y + idx as f32 * row_h;
            if ry + row_h >= body.y && ry <= body.y + body.h {
                self.painter.draw_line(
                    card.x + ROW_PAD_X,
                    ry + 0.5,
                    card.x + card.w - ROW_PAD_X,
                    ry + 0.5,
                    1.0,
                    &t.border,
                );
                self.painter.draw_text(
                    name,
                    Rect::new(card.x + ROW_PAD_X, ry, card.w - 110.0, row_h),
                    FontStyle::Mono,
                    TextAlign::Left,
                    &t.text_1,
                );
                self.draw_outline_btn(
                    Rect::new(card.x + card.w - ROW_PAD_X - 64.0, ry + 8.0, 64.0, 28.0),
                    "恢复",
                    false,
                    false,
                    UiAction::RestoreLeakIgnored(idx),
                );
            }
        }
        self.leak_ignored_processes = ignored;
        page.y += card_h + GROUP_GAP;
    }

    // =========================================================================
    // Page 4: 快捷键与交互 (Screenshot 10)
    // =========================================================================

    fn draw_hotkeys_interaction_page(&mut self, page: &mut Rect) {
        self.draw_group_header(
            page,
            "全局快捷键",
            Some("点击按键框即可录制新组合键，按 Esc 取消"),
        );
        let ctrl_w = 212.0;
        let h_row = Self::grouped_row_height(page.w, ctrl_w);
        let card = self.draw_grouped_card_shell(page.x, page.y, page.w, h_row * 4.0);

        let slots = [
            (
                0u8,
                "唤起 / 隐藏主窗口",
                "在任意应用界面快速显示或收起 Velt 主窗口",
                self.toggle_window_hotkey,
            ),
            (
                1u8,
                "显示 / 隐藏桌面浮窗",
                "一键切换桌面悬浮仪表的显示状态",
                self.toggle_pill_hotkey,
            ),
            (
                2u8,
                "全局一键清理内存",
                "在后台立即执行当前配置的内存释放策略",
                self.memory_clean_hotkey,
            ),
            (
                3u8,
                "启动窗口进程探测器",
                "激活准星拖拽以定位任意桌面窗口所属进程",
                self.hunter_hotkey,
            ),
        ];

        for (i, (slot, title, desc, hotkey)) in slots.iter().enumerate() {
            let ry = card.y + i as f32 * h_row;
            let ctrl = self.draw_grouped_row(
                card.x,
                ry,
                card.w,
                h_row,
                i > 0,
                title,
                desc,
                (ctrl_w, 30.0),
            );
            let recording = self.hotkey_recording && self.hotkey_recording_slot == Some(*slot);
            let key_w = (ctrl.w - 58.0).max(90.0);
            let key_r = Rect::new(ctrl.x, ctrl.y, key_w, 30.0);
            let clr_r = Rect::new(key_r.x + key_r.w + 8.0, ctrl.y, 50.0, 30.0);

            let mut buf = std::mem::take(&mut self.label_buf);
            buf.clear();
            if recording {
                buf.push_str("请按组合键...");
            } else if let Some(hk) = hotkey {
                let _ = write!(&mut buf, "{hk}");
            } else {
                buf.push_str("未设置");
            }
            let t = self.theme;
            self.painter.fill_rounded_rect(
                key_r,
                7.0,
                if recording { &t.accent_soft } else { &t.subtle },
            );
            self.painter.stroke_rounded_rect(
                key_r,
                7.0,
                if recording { 1.4 } else { 1.0 },
                if recording { &t.accent } else { &t.border },
            );
            self.painter.draw_text(
                &buf,
                key_r,
                FontStyle::SmallMono,
                TextAlign::Center,
                if recording {
                    &t.accent
                } else if hotkey.is_some() {
                    &t.text_1
                } else {
                    &t.text_3
                },
            );
            self.label_buf = buf;
            self.push_hit(key_r, UiAction::RecordGlobalHotkey(*slot));
            self.draw_outline_btn(
                clr_r,
                "清除",
                false,
                false,
                UiAction::ClearGlobalHotkey(*slot),
            );
        }
        page.y += h_row * 4.0 + GROUP_GAP;

        // Main window & table interaction card
        self.draw_group_header(page, "主窗口与表格交互", None);
        let i1 = Self::grouped_row_height(page.w, 128.0);
        let i2 = Self::grouped_row_height(page.w, 198.0);
        let i3 = Self::grouped_row_height(page.w, 34.0);
        let i4 = Self::grouped_row_height(page.w, 34.0);
        let card2 = self.draw_grouped_card_shell(page.x, page.y, page.w, i1 + i2 + i3 + i4);

        let mut ry = card2.y;
        let c1 = self.draw_grouped_row(
            card2.x,
            ry,
            card2.w,
            i1,
            false,
            "默认启动视图",
            "打开主窗口时默认展示的功能标签页",
            (128.0, 30.0),
        );
        let tab_label = match self.default_tab {
            0 => "进程 ▾",
            1 => "性能 ▾",
            2 => "历史记录 ▾",
            3 => "网络 ▾",
            4 => "服务 ▾",
            5 => "启动项 ▾",
            6 => "内存清理 ▾",
            _ => "用户 ▾",
        };
        self.draw_outline_btn(c1, tab_label, false, false, UiAction::CycleDefaultTab);
        ry += i1;

        let c2 = self.draw_grouped_row(
            card2.x,
            ry,
            card2.w,
            i2,
            true,
            "点击关闭按钮时",
            "控制点击主窗口右上角关闭图标的行为",
            (198.0, 30.0),
        );
        self.draw_segmented_control(
            c2,
            &[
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
                (
                    "询问",
                    self.close_behavior == CloseBehavior::Ask,
                    UiAction::SetCloseBehavior(CloseBehavior::Ask),
                ),
            ],
        );
        ry += i2;

        let c3 = self.draw_grouped_row(
            card2.x,
            ry,
            card2.w,
            i3,
            true,
            "主窗口始终置顶",
            "保持 Velt 窗口悬浮于其他常规应用之上",
            (32.0, 18.0),
        );
        self.draw_pill_switch(c3, self.always_on_top, UiAction::ToggleAlwaysOnTop);
        ry += i3;

        let c4 = self.draw_grouped_row(
            card2.x,
            ry,
            card2.w,
            i4,
            true,
            "悬停列表时冻结排序跳动",
            "鼠标停留在进程表格上时锁定行顺序，防止误点",
            (32.0, 18.0),
        );
        self.draw_pill_switch(c4, self.hover_pause_sort, UiAction::ToggleHoverPauseSort);

        page.y += i1 + i2 + i3 + i4 + GROUP_GAP;
    }

    // =========================================================================
    // Page 5: 系统与配置 (Screenshot 11)
    // =========================================================================

    fn draw_system_config_page(&mut self, page: &mut Rect, _state: &AppState) {
        let t = self.theme;
        // Group 1: Autostart & Windows integration
        self.draw_group_header(page, "开机自启动与 Windows 集成", None);
        let h1 = Self::grouped_row_height(page.w, 258.0);
        let h2 = Self::grouped_row_height(page.w, 34.0);
        let h3 = Self::grouped_row_height(page.w, 34.0);
        let card1 = self.draw_grouped_card_shell(page.x, page.y, page.w, h1 + h2 + h3);

        let mut ry = card1.y;
        let auto_strategy = if matches!(self.elevated_autostart, AutostartState::Enabled) {
            2u8
        } else if matches!(self.launch_at_startup, AutostartState::Enabled) {
            1u8
        } else {
            0u8
        };
        let auto_desc = match &self.elevated_autostart {
            AutostartState::Foreign => "另一位置或账户正在使用高权限自启，请先在那里关闭",
            AutostartState::InvalidConfiguration => "高权限自启配置异常，点击修复或重新切换",
            _ => "登录后静默启动至系统托盘；管理员模式通过计划任务免 UAC",
        };
        let c1 = self.draw_grouped_row(
            card1.x,
            ry,
            card1.w,
            h1,
            false,
            "开机自启动策略",
            auto_desc,
            (258.0, 30.0),
        );
        self.draw_segmented_control(
            c1,
            &[
                (
                    "关闭",
                    auto_strategy == 0,
                    UiAction::SetAutostartStrategy(0),
                ),
                (
                    "标准自启",
                    auto_strategy == 1,
                    UiAction::SetAutostartStrategy(1),
                ),
                (
                    "管理员免 UAC",
                    auto_strategy == 2,
                    UiAction::SetAutostartStrategy(2),
                ),
            ],
        );
        ry += h1;

        let c2 = self.draw_grouped_row(
            card1.x,
            ry,
            card1.w,
            h2,
            true,
            "设为默认任务管理器 (IFEO)",
            "通过 Ctrl+Shift+Esc 或右键任务栏时直接唤起 Velt",
            (32.0, 18.0),
        );
        self.draw_pill_switch(c2, self.ifeo_enabled, UiAction::ToggleIfeo);
        ry += h2;

        let c3 = self.draw_grouped_row(
            card1.x,
            ry,
            card1.w,
            h3,
            true,
            "Direct2D 硬件加速渲染",
            "使用 GPU 合成高帧率图表与平滑滚动（关闭后回退软件渲染）",
            (32.0, 18.0),
        );
        self.draw_pill_switch(
            c3,
            self.painter.render_preference() == RenderPreference::Auto,
            UiAction::ToggleHardwareAcceleration,
        );
        page.y += h1 + h2 + h3 + GROUP_GAP;

        // Group 2: Backup, migration & reset
        self.draw_group_header(page, "配置备份、迁移与重置", None);
        let b1 = Self::grouped_row_height(page.w, 200.0);
        let b2 = Self::grouped_row_height(page.w, 96.0);
        let card2 = self.draw_grouped_card_shell(page.x, page.y, page.w, b1 + b2);

        let mut ry2 = card2.y;
        let bc1 = self.draw_grouped_row(
            card2.x,
            ry2,
            card2.w,
            b1,
            false,
            "导出与导入配置",
            "将全部偏好、浮窗形态与状态栏设置备份为 JSON 文件",
            (200.0, 30.0),
        );
        self.draw_system_icon_btn(
            Rect::new(bc1.x, bc1.y, 96.0, 30.0),
            "导出 JSON",
            0,
            false,
            UiAction::ExportSettingsJson,
        );
        self.draw_system_icon_btn(
            Rect::new(bc1.x + 104.0, bc1.y, 96.0, 30.0),
            "导入配置",
            1,
            false,
            UiAction::ImportSettingsJson,
        );
        ry2 += b1;

        let bc2 = self.draw_grouped_row(
            card2.x,
            ry2,
            card2.w,
            b2,
            true,
            "恢复出厂默认设置",
            "重置全部偏好、浮窗形态与状态栏配置，不影响已创建的看门狗规则",
            (96.0, 30.0),
        );
        self.draw_system_icon_btn(bc2, "恢复默认", 2, true, UiAction::ResetSettingsDefault);
        page.y += b1 + b2 + GROUP_GAP;

        // Group 3: Version & Update Center
        let mut fmt_buf = std::mem::take(&mut self.fmt_buf);
        fmt_buf.clear();
        let last_check_hint = if let Some(ts) = self.last_update_check {
            fmt_buf.push_str("上次检查 ");
            let mut hms_buf = std::mem::take(&mut self.label_buf);
            let hms = velt_core::format_unix_local_hms_into(&mut hms_buf, ts);
            fmt_buf.push_str(hms);
            self.label_buf = hms_buf;
            fmt_buf.as_str()
        } else {
            "尚未检查"
        };
        self.draw_group_header(page, "版本与更新中心", Some(last_check_hint));
        self.fmt_buf = fmt_buf;

        let is_avail = matches!(self.update_status, UpdateStatus::Available { .. });
        let hero_h = 74.0_f32;
        let detail_h = if is_avail { 76.0_f32 } else { 0.0_f32 };
        let u1 = Self::grouped_row_height(page.w, 224.0);
        let card3 = self.draw_grouped_card_shell(page.x, page.y, page.w, hero_h + detail_h + u1);

        // Top section: Velt 4-bar badge + Version/Channel title + Status subtitle + Primary CTA
        #[cfg(test)]
        self.settings_row_bounds
            .borrow_mut()
            .push(Rect::new(card3.x, card3.y, card3.w, hero_h));

        let badge = Rect::new(card3.x + 16.0, card3.y + (hero_h - 40.0) * 0.5, 40.0, 40.0);
        self.draw_velt_four_bar_badge(badge);

        let btn_w = 104.0_f32;
        let btn_h = 32.0_f32;
        let btn_r = Rect::new(
            card3.x + card3.w - 16.0 - btn_w,
            card3.y + (hero_h - btn_h) * 0.5,
            btn_w,
            btn_h,
        );
        let info_x = badge.x + badge.w + 14.0;
        let info_w = (btn_r.x - info_x - 12.0).max(80.0);

        let mut fmt_buf = std::mem::take(&mut self.fmt_buf);
        let mut label_buf = std::mem::take(&mut self.label_buf);
        fmt_buf.clear();
        let channel_label = match &self.update_status {
            UpdateStatus::Available {
                prerelease: Some(true),
                ..
            } => "测试版通道",
            _ => "稳定版通道",
        };
        let _ = write!(
            &mut fmt_buf,
            "Velt v{} · {channel_label}",
            env!("CARGO_PKG_VERSION")
        );
        self.painter.draw_text(
            &fmt_buf,
            Rect::new(info_x, card3.y + 16.0, info_w, 20.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            &t.text_1,
        );

        let (sub_color, btn_kind) = match &self.update_status {
            UpdateStatus::Idle => {
                label_buf.clear();
                label_buf.push_str("点击右侧按钮检查最新版本");
                (t.text_2, 0u8)
            }
            UpdateStatus::Checking => {
                label_buf.clear();
                label_buf.push_str("正在检查更新…");
                (t.text_2, 1u8)
            }
            UpdateStatus::UpToDate { .. } => {
                label_buf.clear();
                label_buf.push_str("当前已是最新版本");
                (t.text_2, 0u8)
            }
            UpdateStatus::Available {
                latest_tag,
                download_url,
                asset_size_bytes,
                published_at,
                ..
            } => {
                label_buf.clear();
                let _ = write!(&mut label_buf, "发现新版本 {latest_tag}");
                let date_str = published_at
                    .as_deref()
                    .and_then(|s| s.get(..10))
                    .filter(|d| {
                        d.as_bytes().get(4) == Some(&b'-') && d.as_bytes().get(7) == Some(&b'-')
                    });
                match (asset_size_bytes, date_str) {
                    (Some(bytes), Some(date)) => {
                        let mb = *bytes as f64 / (1024.0 * 1024.0);
                        let _ = write!(&mut label_buf, " ({mb:.1} MB · {date})");
                    }
                    (Some(bytes), None) => {
                        let mb = *bytes as f64 / (1024.0 * 1024.0);
                        let _ = write!(&mut label_buf, " ({mb:.1} MB)");
                    }
                    (None, Some(date)) => {
                        let _ = write!(&mut label_buf, " ({date})");
                    }
                    (None, None) => {}
                }
                (t.accent, if download_url.is_some() { 4u8 } else { 5u8 })
            }
            UpdateStatus::Downloading { latest_tag } => {
                label_buf.clear();
                let _ = write!(&mut label_buf, "正在下载 {latest_tag}…");
                (t.accent, 2u8)
            }
            UpdateStatus::ReadyToRestart { latest_tag } => {
                label_buf.clear();
                let _ = write!(&mut label_buf, "更新 {latest_tag} 已就绪，即将安装重启");
                (t.accent, 3u8)
            }
            UpdateStatus::Error(err) => {
                label_buf.clear();
                let _ = write!(&mut label_buf, "检查更新失败：{err}");
                (t.danger, 0u8)
            }
        };
        self.painter.draw_text(
            &label_buf,
            Rect::new(info_x, card3.y + 39.0, info_w, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            &sub_color,
        );

        match btn_kind {
            1 => {
                self.painter.fill_rounded_rect(btn_r, 7.0, &t.subtle);
                self.painter.stroke_rounded_rect(btn_r, 7.0, 1.0, &t.border);
                self.painter.draw_text(
                    "检查中…",
                    btn_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
            }
            2 => {
                self.painter.fill_rounded_rect(btn_r, 7.0, &t.subtle);
                self.painter.stroke_rounded_rect(btn_r, 7.0, 1.0, &t.border);
                self.painter.draw_text(
                    "下载中…",
                    btn_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.text_3,
                );
            }
            3 => {
                self.painter.fill_rounded_rect(btn_r, 7.0, &t.accent_soft);
                self.painter.draw_text(
                    "即将重启",
                    btn_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.accent,
                );
            }
            4 | 5 => {
                let hov =
                    !self.any_overlay_open() && btn_r.contains(self.hover_pos.0, self.hover_pos.1);
                let bg = if hov { fade_color(t.ink, 0.88) } else { t.ink };
                self.painter.fill_rounded_rect(btn_r, 7.0, &bg);
                self.draw_download_icon(btn_r.x + 12.0, btn_r.y + btn_r.h * 0.5, &t.ink_inv);
                self.painter.draw_text(
                    if btn_kind == 4 {
                        "下载更新"
                    } else {
                        "前往下载"
                    },
                    Rect::new(btn_r.x + 24.0, btn_r.y, btn_r.w - 30.0, btn_r.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    &t.ink_inv,
                );
                self.push_hit(
                    btn_r,
                    if btn_kind == 4 {
                        UiAction::InstallUpdate
                    } else {
                        UiAction::OpenReleasePage
                    },
                );
            }
            _ => {
                self.draw_system_icon_btn(btn_r, "检查更新", 3, false, UiAction::CheckForUpdates);
            }
        }

        let mut ry3 = card3.y + hero_h;

        // Expanded lower section when a newer version is available
        if let UpdateStatus::Available {
            latest_tag,
            summary,
            skipped,
            ..
        } = &self.update_status
        {
            let skipped = *skipped;
            self.painter.draw_line(
                card3.x + 16.0,
                ry3 + 0.5,
                card3.x + card3.w - 16.0,
                ry3 + 0.5,
                1.0,
                &t.border,
            );
            fmt_buf.clear();
            let _ = write!(
                &mut fmt_buf,
                "v{} → {latest_tag}",
                env!("CARGO_PKG_VERSION")
            );
            if !summary.trim().is_empty() {
                fmt_buf.push_str(" · ");
                fmt_buf.push_str(summary.trim());
            }
            label_buf.clear();
            if skipped {
                let _ = write!(&mut label_buf, "已跳过 {latest_tag}");
            } else {
                let _ = write!(&mut label_buf, "跳过 {latest_tag}");
            }
            self.painter.draw_text(
                &fmt_buf,
                Rect::new(card3.x + 16.0, ry3 + 12.0, card3.w - 32.0, 18.0),
                FontStyle::Small,
                TextAlign::Left,
                &t.text_2,
            );

            // Bottom action row: left [📄 查看完整更新日志], right 跳过 v0.2.y / 已跳过 v0.2.y
            let action_y = ry3 + 38.0;
            let log_r = Rect::new(card3.x + 16.0, action_y, 146.0, 28.0);
            let log_hov =
                !self.any_overlay_open() && log_r.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.fill_rounded_rect(
                log_r,
                7.0,
                if log_hov { &t.nav_active } else { &t.panel },
            );
            self.painter.stroke_rounded_rect(
                log_r,
                7.0,
                1.0,
                if log_hov { &t.border_strong } else { &t.border },
            );
            self.draw_doc_icon(log_r.x + 10.0, log_r.y + log_r.h * 0.5, &t.text_2);
            self.painter.draw_text(
                "查看完整更新日志",
                Rect::new(log_r.x + 24.0, log_r.y, log_r.w - 30.0, log_r.h),
                FontStyle::Small,
                TextAlign::Center,
                &t.text_1,
            );
            self.push_hit(log_r, UiAction::OpenReleasePage);

            let skip_w = 112.0_f32;
            let skip_r = Rect::new(card3.x + card3.w - 16.0 - skip_w, action_y, skip_w, 28.0);
            let skip_hov = !skipped
                && !self.any_overlay_open()
                && skip_r.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.draw_text(
                &label_buf,
                skip_r,
                FontStyle::Small,
                TextAlign::Right,
                if skip_hov { &t.text_1 } else { &t.text_3 },
            );
            if !skipped {
                self.push_hit(skip_r, UiAction::SkipUpdateVersion);
            }

            ry3 += detail_h;
        }
        self.fmt_buf = fmt_buf;
        self.label_buf = label_buf;

        // Divider before Update Policy row
        self.painter.draw_line(
            card3.x + 16.0,
            ry3 + 0.5,
            card3.x + card3.w - 16.0,
            ry3 + 0.5,
            1.0,
            &t.border,
        );
        let upd_strat = if self.auto_update {
            1u8
        } else if self.auto_check_update {
            0u8
        } else {
            2u8
        };
        let uc1 = self.draw_grouped_row(
            card3.x,
            ry3,
            card3.w,
            u1,
            true,
            "更新策略",
            "控制启动时检查 GitHub Release 新版本的方式",
            (224.0, 30.0),
        );
        self.draw_segmented_control(
            uc1,
            &[
                ("发现提醒", upd_strat == 0, UiAction::SetUpdateStrategy(0)),
                ("自动更新", upd_strat == 1, UiAction::SetUpdateStrategy(1)),
                ("仅手动", upd_strat == 2, UiAction::SetUpdateStrategy(2)),
            ],
        );
        page.y += hero_h + detail_h + u1 + GROUP_GAP;
    }

    fn draw_system_icon_btn(
        &mut self,
        r: Rect,
        label: &str,
        icon_kind: u8,
        danger: bool,
        action: UiAction,
    ) {
        let t = self.theme;
        let hov = !self.any_overlay_open() && r.contains(self.hover_pos.0, self.hover_pos.1);
        let bg = if danger {
            if hov {
                rgba(0xEF, 0x44, 0x44, 0.12)
            } else {
                t.panel
            }
        } else if hov {
            t.nav_active
        } else {
            t.panel
        };
        let border = if danger {
            t.danger
        } else if hov {
            t.border_strong
        } else {
            t.border
        };
        let fg = if danger { t.danger } else { t.text_1 };
        self.painter.fill_rounded_rect(r, 7.0, &bg);
        self.painter.stroke_rounded_rect(r, 7.0, 1.0, &border);

        let ix = r.x + 11.0;
        let cy = r.y + r.h * 0.5;
        match icon_kind {
            0 => {
                // Download arrow into tray (导出 JSON)
                self.painter
                    .draw_line(ix + 5.0, cy - 4.5, ix + 5.0, cy + 2.0, 1.25, &fg);
                self.painter
                    .draw_line(ix + 2.5, cy - 0.5, ix + 5.0, cy + 2.2, 1.25, &fg);
                self.painter
                    .draw_line(ix + 7.5, cy - 0.5, ix + 5.0, cy + 2.2, 1.25, &fg);
                self.painter
                    .draw_line(ix + 1.5, cy + 4.2, ix + 8.5, cy + 4.2, 1.25, &fg);
            }
            1 => {
                // Upload arrow from tray (导入配置)
                self.painter
                    .draw_line(ix + 5.0, cy + 2.2, ix + 5.0, cy - 4.2, 1.25, &fg);
                self.painter
                    .draw_line(ix + 2.5, cy - 1.5, ix + 5.0, cy - 4.2, 1.25, &fg);
                self.painter
                    .draw_line(ix + 7.5, cy - 1.5, ix + 5.0, cy - 4.2, 1.25, &fg);
                self.painter
                    .draw_line(ix + 1.5, cy + 4.2, ix + 8.5, cy + 4.2, 1.25, &fg);
            }
            2 => {
                // Circular reset arrow (恢复默认)
                self.painter
                    .draw_arc_gauge(ix + 5.2, cy + 0.2, 4.3, 1.25, 100.0, fg, fg);
                self.painter
                    .draw_line(ix + 1.2, cy - 3.6, ix + 1.2, cy - 0.6, 1.25, &fg);
                self.painter
                    .draw_line(ix + 1.2, cy - 0.6, ix + 4.2, cy - 0.6, 1.25, &fg);
            }
            _ => {
                // Sparkle / update star (检查更新)
                self.painter
                    .draw_line(ix + 5.0, cy - 4.5, ix + 5.0, cy + 4.5, 1.2, &fg);
                self.painter.draw_line(ix + 0.8, cy, ix + 9.2, cy, 1.2, &fg);
                self.painter
                    .draw_line(ix + 2.4, cy - 2.6, ix + 7.6, cy + 2.6, 1.0, &fg);
                self.painter
                    .draw_line(ix + 7.6, cy - 2.6, ix + 2.4, cy + 2.6, 1.0, &fg);
            }
        }
        self.painter.draw_text(
            label,
            Rect::new(r.x + 24.0, r.y, r.w - 30.0, r.h),
            FontStyle::Small,
            TextAlign::Center,
            &fg,
        );
        self.push_hit(r, action);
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
}
