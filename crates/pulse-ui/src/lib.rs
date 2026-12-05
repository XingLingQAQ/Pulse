pub mod painter;
pub mod theme;

use painter::{FontStyle, Painter, Rect, TextAlign};
use pulse_state::{AppState, ProcessFilter, ProcessRow, SortColumn, ViewMode};
use taffy::prelude::*;
use theme::Theme;
use windows::Win32::Foundation::HWND;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Processes,
    Performance,
    Network,
    Startup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    None,
    SelectTab(ActiveTab),
    SetMode(ViewMode),
    SetFilter(ProcessFilter),
    CycleSort,
    TogglePause,
    ToggleTheme,
    ToggleRenderMode,
    FocusSearch,
    EndSelected,
    SelectProcess(u32),
    WinMinimize,
    WinMaximize,
    WinClose,
}

#[derive(Debug, Clone, Copy)]
struct HitRegion {
    rect: Rect,
    action: UiAction,
}

pub struct PulseUi {
    pub theme: Theme,
    pub active_tab: ActiveTab,
    pub search_focused: bool,
    pub scroll_offset: f32,
    pub hover_pos: (f32, f32),
    pub width: f32,
    pub height: f32,
    pub status_toast: Option<String>,
    painter: Painter,
    hit_regions: Vec<HitRegion>,
    header_rect: Rect,
    list_viewport: Rect,
}

const SIDEBAR_W: f32 = 196.0;
const HEADER_H: f32 = 54.0;
const KPI_H: f32 = 68.0;
const SUBBAR_H: f32 = 42.0;
const COLHDR_H: f32 = 28.0;
const ROW_H: f32 = 38.0;

impl PulseUi {
    pub fn new(dpi: u32) -> windows_core::Result<Self> {
        Ok(Self {
            theme: Theme::light(),
            active_tab: ActiveTab::Processes,
            search_focused: false,
            scroll_offset: 0.0,
            hover_pos: (-1.0, -1.0),
            width: 1180.0,
            height: 760.0,
            status_toast: None,
            painter: Painter::new(dpi)?,
            hit_regions: Vec::with_capacity(64),
            header_rect: Rect::default(),
            list_viewport: Rect::default(),
        })
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.painter.set_dpi(dpi);
    }

    pub fn resize(&mut self, phys_w: u32, phys_h: u32, dpi: u32) {
        let scale = (dpi.max(96) as f32) / 96.0;
        self.width = (phys_w as f32 / scale).max(1.0);
        self.height = (phys_h as f32 / scale).max(1.0);
        self.painter.resize(phys_w, phys_h);
    }

    pub fn toggle_software_render(&mut self) {
        self.painter.toggle_software();
    }

    pub fn scroll(&mut self, wheel_steps: f32, total_rows: usize) {
        let content_h = (total_rows as f32) * (ROW_H + 2.0);
        let max_scroll = (content_h - self.list_viewport.h).max(0.0);
        self.scroll_offset = (self.scroll_offset - wheel_steps * 56.0).clamp(0.0, max_scroll);
    }

    pub fn hit_test(&self, x: f32, y: f32) -> UiAction {
        for region in self.hit_regions.iter().rev() {
            if region.rect.contains(x, y) {
                return region.action;
            }
        }
        UiAction::None
    }

    pub fn is_drag_region(&self, x: f32, y: f32) -> bool {
        if !self.header_rect.contains(x, y) && !(x < SIDEBAR_W && y < 50.0) {
            return false;
        }
        self.hit_test(x, y) == UiAction::None
    }

    fn compute_shell_layout(&self) -> (Rect, Rect, Rect) {
        let mut taffy: TaffyTree<()> = TaffyTree::new();
        let sidebar = taffy
            .new_leaf(Style {
                size: Size {
                    width: length(SIDEBAR_W),
                    height: percent(1.0_f32),
                },
                flex_shrink: 0.0,
                ..Default::default()
            })
            .ok();
        let header = taffy
            .new_leaf(Style {
                size: Size {
                    width: percent(1.0_f32),
                    height: length(HEADER_H),
                },
                flex_shrink: 0.0,
                ..Default::default()
            })
            .ok();
        let body = taffy
            .new_leaf(Style {
                flex_grow: 1.0,
                size: Size {
                    width: percent(1.0_f32),
                    height: auto(),
                },
                ..Default::default()
            })
            .ok();

        if let (Some(sb), Some(hd), Some(bd)) = (sidebar, header, body) {
            if let Ok(main_col) = taffy.new_with_children(
                Style {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    size: Size {
                        width: auto(),
                        height: percent(1.0_f32),
                    },
                    ..Default::default()
                },
                &[hd, bd],
            ) {
                if let Ok(root) = taffy.new_with_children(
                    Style {
                        flex_direction: FlexDirection::Row,
                        size: Size {
                            width: length(self.width),
                            height: length(self.height),
                        },
                        ..Default::default()
                    },
                    &[sb, main_col],
                ) {
                    let _ = taffy.compute_layout(
                        root,
                        Size {
                            width: AvailableSpace::Definite(self.width),
                            height: AvailableSpace::Definite(self.height),
                        },
                    );
                    if let (Ok(sb_l), Ok(mc_l), Ok(hd_l), Ok(bd_l)) = (
                        taffy.layout(sb),
                        taffy.layout(main_col),
                        taffy.layout(hd),
                        taffy.layout(bd),
                    ) {
                        return (
                            Rect::new(sb_l.location.x, sb_l.location.y, sb_l.size.width, sb_l.size.height),
                            Rect::new(
                                mc_l.location.x + hd_l.location.x,
                                mc_l.location.y + hd_l.location.y,
                                hd_l.size.width,
                                hd_l.size.height,
                            ),
                            Rect::new(
                                mc_l.location.x + bd_l.location.x,
                                mc_l.location.y + bd_l.location.y,
                                bd_l.size.width,
                                bd_l.size.height,
                            ),
                        );
                    }
                }
            }
        }

        (
            Rect::new(0.0, 0.0, SIDEBAR_W, self.height),
            Rect::new(SIDEBAR_W, 0.0, (self.width - SIDEBAR_W).max(1.0), HEADER_H),
            Rect::new(
                SIDEBAR_W,
                HEADER_H,
                (self.width - SIDEBAR_W).max(1.0),
                (self.height - HEADER_H).max(1.0),
            ),
        )
    }

    pub fn paint(&mut self, hwnd: HWND, state: &AppState) {
        let t = self.theme;
        if self.painter.begin(hwnd, t.surface).is_err() {
            return;
        }

        self.hit_regions.clear();
        let (sidebar_r, header_r, body_r) = self.compute_shell_layout();
        self.header_rect = header_r;

        let rows = state.visible_rows();
        self.draw_sidebar(sidebar_r, state, rows.len());
        self.draw_header(header_r, state);

        match self.active_tab {
            ActiveTab::Processes => self.draw_processes_tab(body_r, state, &rows),
            ActiveTab::Performance => self.draw_placeholder_tab(body_r, "性能", "Phase 2 将接入 60 秒实时折线图与硬件指标"),
            ActiveTab::Network => self.draw_placeholder_tab(body_r, "端口与网络", "Phase 3 将接入 IP Helper 端口反查与 ETW 流量监控"),
            ActiveTab::Startup => self.draw_placeholder_tab(body_r, "启动项", "Phase 4 将接入注册表 Run、启动目录与计划任务管理"),
        }

        if let Some(toast) = &self.status_toast {
            let tw = 220.0;
            let th = 30.0;
            let tr = Rect::new(self.width - tw - 18.0, self.height - th - 16.0, tw, th);
            self.painter.fill_rounded_rect(tr, 8.0, t.ink);
            self.painter
                .draw_text(toast, tr, FontStyle::Small, TextAlign::Center, t.ink_inv);
        }

        self.painter.end();
    }

    fn draw_sidebar(&mut self, r: Rect, state: &AppState, proc_count: usize) {
        let t = self.theme;
        self.painter.fill_rect(r, t.sidebar);
        self.painter
            .draw_line(r.x + r.w - 0.5, r.y, r.x + r.w - 0.5, r.y + r.h, 1.0, t.border);

        // Brand mark
        self.painter.fill_circle(r.x + 26.0, r.y + 27.0, 4.0, t.ink);
        self.painter.draw_text(
            "Pulse",
            Rect::new(r.x + 38.0, r.y + 14.0, 120.0, 26.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );

        let nav_items = [
            (ActiveTab::Processes, "进程", Some(proc_count)),
            (ActiveTab::Performance, "性能", None),
            (ActiveTab::Network, "端口与网络", None),
            (ActiveTab::Startup, "启动项", None),
        ];

        let mut y = r.y + 58.0;
        for (tab, label, badge) in nav_items {
            let btn = Rect::new(r.x + 12.0, y, r.w - 24.0, 34.0);
            let active = self.active_tab == tab;
            let hovered = btn.contains(self.hover_pos.0, self.hover_pos.1);

            if active {
                self.painter.fill_rounded_rect(btn, 8.0, t.nav_active);
            } else if hovered {
                self.painter.fill_rounded_rect(btn, 8.0, t.hover);
            }

            self.painter.draw_text(
                label,
                Rect::new(btn.x + 12.0, btn.y, btn.w - 50.0, btn.h),
                if active { FontStyle::BodyMedium } else { FontStyle::Body },
                TextAlign::Left,
                if active { t.text_1 } else { t.text_2 },
            );

            if let Some(cnt) = badge {
                self.painter.draw_text(
                    &cnt.to_string(),
                    Rect::new(btn.x + btn.w - 44.0, btn.y, 34.0, btn.h),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    t.text_3,
                );
            }

            self.hit_regions.push(HitRegion {
                rect: btn,
                action: UiAction::SelectTab(tab),
            });
            y += 38.0;
        }

        // Bottom quiet metadata
        let meta_y = r.y + r.h - 74.0;
        self.painter
            .draw_line(r.x + 16.0, meta_y, r.x + r.w - 16.0, meta_y, 1.0, t.border);

        let self_mem = state
            .latest
            .as_ref()
            .map(|s| format_bytes_short(s.summary.self_private_bytes))
            .unwrap_or_else(|| "--".to_string());

        self.painter.draw_text(
            "内存占用",
            Rect::new(r.x + 18.0, meta_y + 10.0, 72.0, 20.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            &self_mem,
            Rect::new(r.x + 90.0, meta_y + 10.0, r.w - 108.0, 20.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_2,
        );

        let render_row = Rect::new(r.x + 14.0, meta_y + 34.0, r.w - 28.0, 24.0);
        if render_row.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(render_row, 6.0, t.hover);
        }
        self.painter.draw_text(
            "渲染引擎",
            Rect::new(r.x + 18.0, meta_y + 34.0, 72.0, 24.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            self.painter.backend().label(),
            Rect::new(r.x + 90.0, meta_y + 34.0, r.w - 108.0, 24.0),
            FontStyle::Small,
            TextAlign::Right,
            t.text_2,
        );
        self.hit_regions.push(HitRegion {
            rect: render_row,
            action: UiAction::ToggleRenderMode,
        });
    }

    fn draw_header(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        self.painter
            .draw_line(r.x, r.y + r.h - 0.5, r.x + r.w, r.y + r.h - 0.5, 1.0, t.border);

        // Search input box
        let search_r = Rect::new(r.x + 22.0, r.y + 11.0, 260.0, 32.0);
        self.painter.fill_rounded_rect(search_r, 8.0, t.subtle);
        if self.search_focused {
            self.painter
                .stroke_rounded_rect(search_r, 8.0, 1.0, t.border_strong);
        }
        let search_label = if state.search_query.is_empty() {
            "搜索进程或 PID"
        } else {
            state.search_query.as_str()
        };
        let search_color = if state.search_query.is_empty() {
            t.text_3
        } else {
            t.text_1
        };
        self.painter.draw_text(
            search_label,
            Rect::new(search_r.x + 12.0, search_r.y, search_r.w - 58.0, search_r.h),
            FontStyle::Small,
            TextAlign::Left,
            search_color,
        );
        self.painter.draw_text(
            "Ctrl+F",
            Rect::new(search_r.x + search_r.w - 52.0, search_r.y, 44.0, search_r.h),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_3,
        );
        self.hit_regions.push(HitRegion {
            rect: search_r,
            action: UiAction::FocusSearch,
        });

        // Window controls on far right
        let win_btn_w = 28.0;
        let close_r = Rect::new(r.x + r.w - 16.0 - win_btn_w, r.y + 13.0, win_btn_w, 28.0);
        let max_r = Rect::new(close_r.x - win_btn_w - 4.0, r.y + 13.0, win_btn_w, 28.0);
        let min_r = Rect::new(max_r.x - win_btn_w - 4.0, r.y + 13.0, win_btn_w, 28.0);
        for (btn, sym, act) in [
            (min_r, "—", UiAction::WinMinimize),
            (max_r, "□", UiAction::WinMaximize),
            (close_r, "×", UiAction::WinClose),
        ] {
            if btn.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(btn, 6.0, t.hover);
            }
            self.painter
                .draw_text(sym, btn, FontStyle::Body, TextAlign::Center, t.text_2);
            self.hit_regions.push(HitRegion { rect: btn, action: act });
        }

        // End task button
        let end_r = Rect::new(min_r.x - 88.0, r.y + 11.0, 76.0, 32.0);
        let end_hover = end_r.contains(self.hover_pos.0, self.hover_pos.1);
        if end_hover {
            self.painter.fill_rounded_rect(end_r, 8.0, t.hover);
        }
        self.painter
            .stroke_rounded_rect(end_r, 8.0, 1.0, t.border_strong);
        self.painter.draw_text(
            "结束任务",
            end_r,
            FontStyle::Small,
            TextAlign::Center,
            if end_hover { t.danger } else { t.text_2 },
        );
        self.hit_regions.push(HitRegion {
            rect: end_r,
            action: UiAction::EndSelected,
        });

        // Theme toggle button
        let theme_r = Rect::new(end_r.x - 40.0, r.y + 11.0, 32.0, 32.0);
        if theme_r.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(theme_r, 8.0, t.hover);
        }
        self.painter
            .stroke_rounded_rect(theme_r, 8.0, 1.0, t.border_strong);
        self.painter.draw_text(
            if t.mode == theme::ThemeMode::Light { "☾" } else { "☀" },
            theme_r,
            FontStyle::Body,
            TextAlign::Center,
            t.text_2,
        );
        self.hit_regions.push(HitRegion {
            rect: theme_r,
            action: UiAction::ToggleTheme,
        });

        // Pause / Live button
        let pause_r = Rect::new(theme_r.x - 66.0, r.y + 11.0, 58.0, 32.0);
        if pause_r.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(pause_r, 8.0, t.hover);
        }
        self.painter
            .stroke_rounded_rect(pause_r, 8.0, 1.0, t.border_strong);
        self.painter.draw_text(
            if state.paused { "已冻结" } else { "实时" },
            pause_r,
            FontStyle::Small,
            TextAlign::Center,
            t.text_2,
        );
        self.hit_regions.push(HitRegion {
            rect: pause_r,
            action: UiAction::TogglePause,
        });

        // Segmented Normal / Pro toggle
        let seg_r = Rect::new(pause_r.x - 116.0, r.y + 11.0, 108.0, 32.0);
        self.painter.fill_rounded_rect(seg_r, 8.0, t.track);
        let norm_r = Rect::new(seg_r.x + 2.0, seg_r.y + 2.0, 52.0, 28.0);
        let pro_r = Rect::new(seg_r.x + 54.0, seg_r.y + 2.0, 52.0, 28.0);
        if state.mode == ViewMode::Normal {
            self.painter.fill_rounded_rect(norm_r, 6.0, t.surface);
        } else {
            self.painter.fill_rounded_rect(pro_r, 6.0, t.surface);
        }
        self.painter.draw_text(
            "普通",
            norm_r,
            FontStyle::Small,
            TextAlign::Center,
            if state.mode == ViewMode::Normal { t.text_1 } else { t.text_2 },
        );
        self.painter.draw_text(
            "专业",
            pro_r,
            FontStyle::Small,
            TextAlign::Center,
            if state.mode == ViewMode::Pro { t.text_1 } else { t.text_2 },
        );
        self.hit_regions.push(HitRegion {
            rect: norm_r,
            action: UiAction::SetMode(ViewMode::Normal),
        });
        self.hit_regions.push(HitRegion {
            rect: pro_r,
            action: UiAction::SetMode(ViewMode::Pro),
        });
    }

    fn draw_processes_tab(&mut self, r: Rect, state: &AppState, rows: &[ProcessRow]) {
        let t = self.theme;

        // 1. Quiet KPI Strip
        let kpi_r = Rect::new(r.x, r.y, r.w, KPI_H);
        self.painter.draw_line(
            kpi_r.x,
            kpi_r.y + kpi_r.h - 0.5,
            kpi_r.x + kpi_r.w,
            kpi_r.y + kpi_r.h - 0.5,
            1.0,
            t.border,
        );

        let (cpu_val, cpu_sub, mem_val, mem_sub, proc_val, proc_sub, up_val) =
            if let Some(snap) = &state.latest {
                let s = &snap.summary;
                (
                    format!("{:.1}%", s.total_cpu_percent),
                    format!("{} 逻辑核", s.logical_cpus),
                    format_gb(s.memory_used_bytes),
                    format!("/ {}", format_gb(s.memory_total_bytes)),
                    format!("{}", s.process_count),
                    format!("{} 线程", s.thread_count),
                    format_uptime(s.uptime_secs),
                )
            } else {
                (
                    "--".into(),
                    "采集中".into(),
                    "--".into(),
                    "".into(),
                    "--".into(),
                    "".into(),
                    "--".into(),
                )
            };

        let col_w = (kpi_r.w - 44.0) / 4.0;
        let kpis = [
            ("CPU", cpu_val.as_str(), cpu_sub.as_str()),
            ("内存", mem_val.as_str(), mem_sub.as_str()),
            ("进程", proc_val.as_str(), proc_sub.as_str()),
            ("运行时间", up_val.as_str(), "系统快照"),
        ];
        for (idx, (label, val, sub)) in kpis.iter().enumerate() {
            let x = kpi_r.x + 22.0 + col_w * idx as f32;
            self.painter.draw_text(
                label,
                Rect::new(x, kpi_r.y + 12.0, col_w - 8.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                val,
                Rect::new(x, kpi_r.y + 29.0, 108.0, 26.0),
                FontStyle::KpiValue,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                sub,
                Rect::new(x + 92.0, kpi_r.y + 34.0, (col_w - 100.0).max(20.0), 18.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
        }

        // 2. Filter & Sort Sub-bar
        let sub_r = Rect::new(r.x, kpi_r.y + kpi_r.h, r.w, SUBBAR_H);
        self.painter.draw_line(
            sub_r.x,
            sub_r.y + sub_r.h - 0.5,
            sub_r.x + sub_r.w,
            sub_r.y + sub_r.h - 0.5,
            1.0,
            t.border,
        );

        let filters = [
            (ProcessFilter::All, "全部"),
            (ProcessFilter::App, "应用"),
            (ProcessFilter::Background, "后台"),
            (ProcessFilter::HighUsage, "高占用"),
        ];
        let mut fx = sub_r.x + 22.0;
        for (f, label) in filters {
            let w = if label.chars().count() >= 3 { 56.0 } else { 46.0 };
            let btn = Rect::new(fx, sub_r.y + 8.0, w, 26.0);
            let active = state.filter == f;
            if active {
                self.painter.fill_rounded_rect(btn, 6.0, t.selected);
            } else if btn.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(btn, 6.0, t.hover);
            }
            self.painter.draw_text(
                label,
                btn,
                FontStyle::Small,
                TextAlign::Center,
                if active { t.text_1 } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: btn,
                action: UiAction::SetFilter(f),
            });
            fx += w + 4.0;
        }

        let sort_label = match state.sort {
            SortColumn::Memory => "排序: 内存",
            SortColumn::Cpu => "排序: CPU",
            SortColumn::Name => "排序: 名称",
        };
        let sort_r = Rect::new(sub_r.x + sub_r.w - 110.0, sub_r.y + 8.0, 88.0, 26.0);
        if sort_r.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(sort_r, 6.0, t.hover);
        }
        self.painter
            .stroke_rounded_rect(sort_r, 6.0, 1.0, t.border_strong);
        self.painter
            .draw_text(sort_label, sort_r, FontStyle::Small, TextAlign::Center, t.text_2);
        self.hit_regions.push(HitRegion {
            rect: sort_r,
            action: UiAction::CycleSort,
        });

        // 3. Column Header
        let hdr_r = Rect::new(r.x + 22.0, sub_r.y + sub_r.h + 4.0, r.w - 44.0, COLHDR_H);
        let is_pro = state.mode == ViewMode::Pro;
        let col_disk_w = 88.0;
        let col_mem_w = 96.0;
        let col_cpu_w = 76.0;
        let col_pid_w = if is_pro { 68.0 } else { 0.0 };
        let col_name_w = (hdr_r.w - col_disk_w - col_mem_w - col_cpu_w - col_pid_w).max(120.0);

        let x_name = hdr_r.x;
        let x_pid = x_name + col_name_w;
        let x_cpu = x_pid + col_pid_w;
        let x_mem = x_cpu + col_cpu_w;
        let x_disk = x_mem + col_mem_w;

        self.painter.draw_text("名称", Rect::new(x_name, hdr_r.y, col_name_w, hdr_r.h), FontStyle::Small, TextAlign::Left, t.text_3);
        if is_pro {
            self.painter.draw_text("PID", Rect::new(x_pid, hdr_r.y, col_pid_w, hdr_r.h), FontStyle::SmallMono, TextAlign::Left, t.text_3);
        }
        self.painter.draw_text("CPU", Rect::new(x_cpu, hdr_r.y, col_cpu_w, hdr_r.h), FontStyle::Small, TextAlign::Right, t.text_3);
        self.painter.draw_text("内存", Rect::new(x_mem, hdr_r.y, col_mem_w, hdr_r.h), FontStyle::Small, TextAlign::Right, t.text_3);
        self.painter.draw_text("磁盘", Rect::new(x_disk, hdr_r.y, col_disk_w, hdr_r.h), FontStyle::Small, TextAlign::Right, t.text_3);

        // 4. Virtualized Process List
        let list_y = hdr_r.y + hdr_r.h + 2.0;
        let list_h = (r.y + r.h - list_y - 8.0).max(1.0);
        self.list_viewport = Rect::new(r.x + 12.0, list_y, r.w - 24.0, list_h);

        if rows.is_empty() {
            self.painter.draw_text(
                "没有匹配的进程",
                self.list_viewport,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
            return;
        }

        let stride = ROW_H + 2.0;
        let first_idx = (self.scroll_offset / stride).floor().max(0.0) as usize;
        let visible_count = ((list_h / stride).ceil() as usize) + 1;
        let end_idx = (first_idx + visible_count).min(rows.len());

        for idx in first_idx..end_idx {
            let row = &rows[idx];
            let ry = list_y + (idx as f32 * stride) - self.scroll_offset;
            if ry + ROW_H < list_y || ry > list_y + list_h {
                continue;
            }
            let row_r = Rect::new(r.x + 12.0, ry, r.w - 24.0, ROW_H);
            let selected = state.selected_pid == Some(row.pid);
            let hovered = row_r.contains(self.hover_pos.0, self.hover_pos.1);

            if selected {
                self.painter.fill_rounded_rect(row_r, 9.0, t.selected);
            } else if hovered {
                self.painter.fill_rounded_rect(row_r, 9.0, t.hover);
            }

            // Quiet activity dot
            let dot_color = if row.cpu_percent >= 5.0 { t.ink } else { t.text_3 };
            self.painter
                .fill_circle(x_name + 4.0, ry + ROW_H * 0.5, 3.0, dot_color);

            let display_name = if row.child_count > 1 {
                format!("{}  ({})", row.name, row.child_count)
            } else {
                row.name.clone()
            };
            self.painter.draw_text(
                &display_name,
                Rect::new(x_name + 16.0, ry, (col_name_w - 20.0).max(40.0), ROW_H),
                if selected { FontStyle::BodyMedium } else { FontStyle::Body },
                TextAlign::Left,
                t.text_1,
            );

            if is_pro {
                self.painter.draw_text(
                    &row.pid.to_string(),
                    Rect::new(x_pid, ry, col_pid_w, ROW_H),
                    FontStyle::Mono,
                    TextAlign::Left,
                    t.text_3,
                );
            }

            self.painter.draw_text(
                &format!("{:.1}%", row.cpu_percent),
                Rect::new(x_cpu, ry, col_cpu_w, ROW_H),
                FontStyle::Mono,
                TextAlign::Right,
                if row.cpu_percent >= 5.0 { t.text_1 } else { t.text_2 },
            );
            self.painter.draw_text(
                &format_bytes_short(row.memory_bytes),
                Rect::new(x_mem, ry, col_mem_w, ROW_H),
                FontStyle::Mono,
                TextAlign::Right,
                t.text_2,
            );
            self.painter.draw_text(
                &format_rate(row.disk_bytes_per_sec),
                Rect::new(x_disk, ry, col_disk_w, ROW_H),
                FontStyle::Mono,
                TextAlign::Right,
                t.text_3,
            );

            self.hit_regions.push(HitRegion {
                rect: row_r,
                action: UiAction::SelectProcess(row.pid),
            });
        }
    }

    fn draw_placeholder_tab(&self, r: Rect, title: &str, subtitle: &str) {
        let t = self.theme;
        self.painter.draw_text(
            title,
            Rect::new(r.x, r.y + r.h * 0.42, r.w, 28.0),
            FontStyle::Brand,
            TextAlign::Center,
            t.text_1,
        );
        self.painter.draw_text(
            subtitle,
            Rect::new(r.x, r.y + r.h * 0.42 + 30.0, r.w, 22.0),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
    }
}

fn format_bytes_short(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else if mb >= 50.0 {
        format!("{:.0} MB", mb)
    } else {
        format!("{:.1} MB", mb)
    }
}

fn format_gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

fn format_rate(bytes_per_sec: u64) -> String {
    let mb = bytes_per_sec as f64 / (1024.0 * 1024.0);
    format!("{:.1} MB/s", mb)
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{}d {:02}h", days, hours)
    } else {
        format!("{:02}:{:02}", hours, mins)
    }
}
