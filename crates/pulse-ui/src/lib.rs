pub mod painter;
pub mod theme;

use painter::{FontStyle, Painter, Rect, TextAlign};
use pulse_core::{
    ListeningPort, PortProtocol, PriorityClass, ProcessDetail, StartupItem, StartupSource,
};
use pulse_state::{AppState, ProcessFilter, ProcessRow, SortColumn, ViewMode};
use taffy::prelude::*;
use theme::{Theme, ThemeMode};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Processes,
    Performance,
    Network,
    Startup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfMetric {
    Cpu,
    Memory,
    Disk,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    None,
    SelectTab(ActiveTab),
    SelectMetric(PerfMetric),
    SetMode(ViewMode),
    SetFilter(ProcessFilter),
    ToggleTreeView,
    ToggleSuspendSelected,
    CycleSort,
    TogglePause,
    ToggleTheme,
    ToggleRenderMode,
    ToggleIfeo,
    ToggleStartup(usize),
    FocusSearch,
    EndSelected,
    EndTreeSelected,
    TogglePrioritySelected,
    ToggleCoreAffinity(usize),
    CopyCommandLine,
    SelectProcess(u32),
    LocatePortPid(u32),
    KillPortPid(u32),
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
    pub active_metric: PerfMetric,
    pub search_focused: bool,
    pub scroll_offset: f32,
    pub hover_pos: (f32, f32),
    pub width: f32,
    pub height: f32,
    pub status_toast: Option<String>,
    pub selected_detail: Option<ProcessDetail>,
    pub startups: Vec<StartupItem>,
    pub ifeo_enabled: bool,
    painter: Painter,
    hit_regions: Vec<HitRegion>,
    header_rect: Rect,
    search_rect: Rect,
    list_viewport: Rect,
}

const SIDEBAR_W: f32 = 196.0;
const HEADER_H: f32 = 54.0;
const KPI_H: f32 = 68.0;
const SUBBAR_H: f32 = 42.0;
const COLHDR_H: f32 = 28.0;
const ROW_H: f32 = 38.0;
const DRAWER_W: f32 = 296.0;

impl PulseUi {
    pub fn new(dpi: u32) -> windows_core::Result<Self> {
        Ok(Self {
            theme: Theme::light(),
            active_tab: ActiveTab::Processes,
            active_metric: PerfMetric::Cpu,
            search_focused: false,
            scroll_offset: 0.0,
            hover_pos: (-1.0, -1.0),
            width: 1180.0,
            height: 760.0,
            status_toast: None,
            selected_detail: None,
            startups: Vec::new(),
            ifeo_enabled: false,
            painter: Painter::new(dpi)?,
            hit_regions: Vec::with_capacity(96),
            header_rect: Rect::default(),
            search_rect: Rect::default(),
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

    pub fn discard_resources(&mut self) {
        self.painter.discard_resources();
    }

    pub fn toggle_software_render(&mut self) {
        self.painter.toggle_software();
    }

    pub fn ime_position(&self) -> Option<(f32, f32)> {
        if self.search_focused && self.search_rect.w > 0.0 {
            Some((
                self.search_rect.x + 12.0,
                self.search_rect.y + self.search_rect.h + 4.0,
            ))
        } else {
            None
        }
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
                            Rect::new(
                                sb_l.location.x,
                                sb_l.location.y,
                                sb_l.size.width,
                                sb_l.size.height,
                            ),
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
            ActiveTab::Performance => self.draw_performance_tab(body_r, state),
            ActiveTab::Network => self.draw_network_tab(body_r, state),
            ActiveTab::Startup => self.draw_startup_tab(body_r),
        }

        if let Some(toast) = &self.status_toast {
            let tw = 260.0;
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
        self.painter.draw_line(
            r.x + r.w - 0.5,
            r.y,
            r.x + r.w - 0.5,
            r.y + r.h,
            1.0,
            t.border,
        );

        self.painter.fill_circle(r.x + 26.0, r.y + 27.0, 4.0, t.ink);
        self.painter.draw_text(
            "Pulse",
            Rect::new(r.x + 38.0, r.y + 14.0, 120.0, 26.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );

        let port_count = state.latest.as_ref().map(|s| s.ports.len());
        let nav_items = [
            (ActiveTab::Processes, "进程", Some(proc_count)),
            (ActiveTab::Performance, "性能", None),
            (ActiveTab::Network, "端口与网络", port_count),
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
                if active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Body
                },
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

        let meta_y = r.y + r.h - 104.0;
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

        // IFEO TaskMgr takeover switch
        let ifeo_row = Rect::new(r.x + 14.0, meta_y + 64.0, r.w - 28.0, 26.0);
        if ifeo_row.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(ifeo_row, 6.0, t.hover);
        }
        self.painter.draw_text(
            "接管 TaskMgr",
            Rect::new(r.x + 18.0, meta_y + 64.0, 108.0, 26.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_2,
        );
        let sw_r = Rect::new(r.x + r.w - 46.0, meta_y + 69.0, 28.0, 16.0);
        self.painter.fill_rounded_rect(
            sw_r,
            8.0,
            if self.ifeo_enabled {
                t.ink
            } else {
                t.border_strong
            },
        );
        let knob_cx = if self.ifeo_enabled {
            sw_r.x + sw_r.w - 8.0
        } else {
            sw_r.x + 8.0
        };
        self.painter
            .fill_circle(knob_cx, sw_r.y + 8.0, 6.0, t.ink_inv);
        self.hit_regions.push(HitRegion {
            rect: ifeo_row,
            action: UiAction::ToggleIfeo,
        });
    }

    fn draw_header(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        self.painter.draw_line(
            r.x,
            r.y + r.h - 0.5,
            r.x + r.w,
            r.y + r.h - 0.5,
            1.0,
            t.border,
        );

        let search_r = Rect::new(r.x + 22.0, r.y + 11.0, 260.0, 32.0);
        self.search_rect = search_r;
        self.painter.fill_rounded_rect(search_r, 8.0, t.subtle);
        if self.search_focused {
            self.painter
                .stroke_rounded_rect(search_r, 8.0, 1.0, t.border_strong);
        }
        let search_display = if state.search_query.is_empty() {
            if self.search_focused {
                "|".to_string()
            } else {
                "搜索进程、PID 或端口".to_string()
            }
        } else if self.search_focused {
            format!("{}|", state.search_query)
        } else {
            state.search_query.clone()
        };
        let search_color = if state.search_query.is_empty() && !self.search_focused {
            t.text_3
        } else {
            t.text_1
        };
        self.painter.draw_text(
            &search_display,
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
            self.hit_regions.push(HitRegion {
                rect: btn,
                action: act,
            });
        }

        let end_r = Rect::new(min_r.x - 88.0, r.y + 11.0, 76.0, 32.0);
        if self.active_tab == ActiveTab::Processes {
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
        }

        let theme_r = Rect::new(end_r.x - 40.0, r.y + 11.0, 32.0, 32.0);
        if theme_r.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(theme_r, 8.0, t.hover);
        }
        self.painter
            .stroke_rounded_rect(theme_r, 8.0, 1.0, t.border_strong);
        self.painter.draw_text(
            if t.mode == ThemeMode::Light {
                "☾"
            } else {
                "☀"
            },
            theme_r,
            FontStyle::Body,
            TextAlign::Center,
            t.text_2,
        );
        self.hit_regions.push(HitRegion {
            rect: theme_r,
            action: UiAction::ToggleTheme,
        });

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
            if state.mode == ViewMode::Normal {
                t.text_1
            } else {
                t.text_2
            },
        );
        self.painter.draw_text(
            "专业",
            pro_r,
            FontStyle::Small,
            TextAlign::Center,
            if state.mode == ViewMode::Pro {
                t.text_1
            } else {
                t.text_2
            },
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
        let is_pro = state.mode == ViewMode::Pro;

        let kpi_r = Rect::new(r.x, r.y, r.w, KPI_H);
        self.painter.draw_line(
            kpi_r.x,
            kpi_r.y + kpi_r.h - 0.5,
            kpi_r.x + kpi_r.w,
            kpi_r.y + kpi_r.h - 0.5,
            1.0,
            t.border,
        );

        let (cpu_val, cpu_sub, mem_val, mem_sub, disk_val, net_val) =
            if let Some(snap) = &state.latest {
                let s = &snap.summary;
                let net_total = s
                    .net_rx_bytes_per_sec
                    .saturating_add(s.net_tx_bytes_per_sec);
                let ghz = if s.cpu_mhz > 0 {
                    format!("{:.2} GHz", s.cpu_mhz as f32 / 1000.0)
                } else {
                    format!("{} 核", s.logical_cpus)
                };
                (
                    format!("{:.1}%", s.total_cpu_percent),
                    ghz,
                    format_gb(s.memory_used_bytes),
                    format!("/ {}", format_gb(s.memory_total_bytes)),
                    format_rate(s.disk_total_bytes_per_sec),
                    format_rate(net_total),
                )
            } else {
                (
                    "--".into(),
                    "采集中".into(),
                    "--".into(),
                    "".into(),
                    "--".into(),
                    "--".into(),
                )
            };

        let col_w = (kpi_r.w - 44.0) / 4.0;
        let kpis = [
            ("CPU", cpu_val.as_str(), cpu_sub.as_str()),
            ("内存", mem_val.as_str(), mem_sub.as_str()),
            ("磁盘", disk_val.as_str(), "总吞吐"),
            ("网络", net_val.as_str(), "实时"),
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
                Rect::new(x, kpi_r.y + 29.0, 118.0, 26.0),
                FontStyle::KpiValue,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                sub,
                Rect::new(x + 114.0, kpi_r.y + 34.0, (col_w - 122.0).max(20.0), 18.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
        }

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
            let w = if label.chars().count() >= 3 {
                56.0
            } else {
                46.0
            };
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
        self.painter.draw_text(
            sort_label,
            sort_r,
            FontStyle::Small,
            TextAlign::Center,
            t.text_2,
        );
        self.hit_regions.push(HitRegion {
            rect: sort_r,
            action: UiAction::CycleSort,
        });

        if is_pro {
            let susp_r = Rect::new(sort_r.x - 84.0, sub_r.y + 8.0, 76.0, 26.0);
            if susp_r.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(susp_r, 6.0, t.hover);
            }
            self.painter
                .stroke_rounded_rect(susp_r, 6.0, 1.0, t.border_strong);
            self.painter.draw_text(
                "挂起/恢复",
                susp_r,
                FontStyle::Small,
                TextAlign::Center,
                t.text_2,
            );
            self.hit_regions.push(HitRegion {
                rect: susp_r,
                action: UiAction::ToggleSuspendSelected,
            });

            let tree_r = Rect::new(susp_r.x - 66.0, sub_r.y + 8.0, 58.0, 26.0);
            if state.tree_view {
                self.painter.fill_rounded_rect(tree_r, 6.0, t.selected);
            } else if tree_r.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(tree_r, 6.0, t.hover);
            }
            self.painter
                .stroke_rounded_rect(tree_r, 6.0, 1.0, t.border_strong);
            self.painter.draw_text(
                "进程树",
                tree_r,
                FontStyle::Small,
                TextAlign::Center,
                if state.tree_view { t.text_1 } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: tree_r,
                action: UiAction::ToggleTreeView,
            });
        }

        // Workspace area: split into list + Pro inspector drawer
        let ws_y = sub_r.y + sub_r.h;
        let ws_h = (r.y + r.h - ws_y).max(1.0);
        let show_drawer = is_pro && r.w > 700.0;
        let list_area_w = if show_drawer { r.w - DRAWER_W } else { r.w };

        let hdr_r = Rect::new(
            r.x + 22.0,
            ws_y + 4.0,
            (list_area_w - 44.0).max(120.0),
            COLHDR_H,
        );
        let col_port_w = if is_pro { 62.0 } else { 0.0 };
        let col_disk_w = if is_pro { 0.0 } else { 88.0 };
        let col_mem_w = 88.0;
        let col_cpu_w = 66.0;
        let col_pid_w = if is_pro { 62.0 } else { 0.0 };
        let col_name_w =
            (hdr_r.w - col_port_w - col_disk_w - col_mem_w - col_cpu_w - col_pid_w).max(110.0);

        let x_name = hdr_r.x;
        let x_pid = x_name + col_name_w;
        let x_cpu = x_pid + col_pid_w;
        let x_mem = x_cpu + col_cpu_w;
        let x_tail = x_mem + col_mem_w;

        self.painter.draw_text(
            "名称",
            Rect::new(x_name, hdr_r.y, col_name_w, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        if is_pro {
            self.painter.draw_text(
                "PID",
                Rect::new(x_pid, hdr_r.y, col_pid_w, hdr_r.h),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
        }
        self.painter.draw_text(
            "CPU",
            Rect::new(x_cpu, hdr_r.y, col_cpu_w, hdr_r.h),
            FontStyle::Small,
            TextAlign::Right,
            t.text_3,
        );
        self.painter.draw_text(
            "内存",
            Rect::new(x_mem, hdr_r.y, col_mem_w, hdr_r.h),
            FontStyle::Small,
            TextAlign::Right,
            t.text_3,
        );
        if is_pro {
            self.painter.draw_text(
                "端口",
                Rect::new(x_tail, hdr_r.y, col_port_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Right,
                t.text_3,
            );
        } else {
            self.painter.draw_text(
                "磁盘",
                Rect::new(x_tail, hdr_r.y, col_disk_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Right,
                t.text_3,
            );
        }

        let list_y = hdr_r.y + hdr_r.h + 2.0;
        let list_h = (r.y + r.h - list_y - 8.0).max(1.0);
        self.list_viewport = Rect::new(r.x + 12.0, list_y, (list_area_w - 24.0).max(120.0), list_h);

        if rows.is_empty() {
            self.painter.draw_text(
                "没有匹配的进程",
                self.list_viewport,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
        } else {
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
                let row_r = Rect::new(r.x + 12.0, ry, (list_area_w - 24.0).max(120.0), ROW_H);
                let selected = state.selected_pid == Some(row.pid);
                let hovered = row_r.contains(self.hover_pos.0, self.hover_pos.1);

                if selected {
                    self.painter.fill_rounded_rect(row_r, 9.0, t.selected);
                } else if hovered {
                    self.painter.fill_rounded_rect(row_r, 9.0, t.hover);
                }

                let indent = if is_pro && state.tree_view {
                    (row.depth.min(5) as f32) * 14.0
                } else {
                    0.0
                };
                let dot_color = if row.is_suspended {
                    t.border_strong
                } else if row.cpu_percent >= 5.0 {
                    t.ink
                } else {
                    t.text_3
                };
                self.painter
                    .fill_circle(x_name + indent + 4.0, ry + ROW_H * 0.5, 3.0, dot_color);

                let prefix = if is_pro && state.tree_view && row.depth > 0 {
                    "└ "
                } else {
                    ""
                };
                let display_name = if row.child_count > 1 {
                    format!("{}{}  ({})", prefix, row.name, row.child_count)
                } else if row.is_suspended {
                    format!("{}{}  [挂起]", prefix, row.name)
                } else {
                    format!("{}{}", prefix, row.name)
                };
                self.painter.draw_text(
                    &display_name,
                    Rect::new(
                        x_name + indent + 14.0,
                        ry,
                        (col_name_w - indent - 18.0).max(40.0),
                        ROW_H,
                    ),
                    if selected {
                        FontStyle::BodyMedium
                    } else {
                        FontStyle::Body
                    },
                    TextAlign::Left,
                    if row.is_suspended { t.text_3 } else { t.text_1 },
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
                    if row.cpu_percent >= 5.0 {
                        t.text_1
                    } else {
                        t.text_2
                    },
                );
                self.painter.draw_text(
                    &format_bytes_short(row.memory_bytes),
                    Rect::new(x_mem, ry, col_mem_w, ROW_H),
                    FontStyle::Mono,
                    TextAlign::Right,
                    t.text_2,
                );
                if is_pro {
                    let port_txt = row
                        .primary_port
                        .map(|p| format!(":{p}"))
                        .unwrap_or_else(|| "—".to_string());
                    self.painter.draw_text(
                        &port_txt,
                        Rect::new(x_tail, ry, col_port_w, ROW_H),
                        FontStyle::Mono,
                        TextAlign::Right,
                        if row.primary_port.is_some() {
                            t.text_1
                        } else {
                            t.text_3
                        },
                    );
                } else {
                    self.painter.draw_text(
                        &format_rate(row.disk_bytes_per_sec),
                        Rect::new(x_tail, ry, col_disk_w, ROW_H),
                        FontStyle::Mono,
                        TextAlign::Right,
                        t.text_3,
                    );
                }

                self.hit_regions.push(HitRegion {
                    rect: row_r,
                    action: UiAction::SelectProcess(row.pid),
                });
            }
        }

        if show_drawer {
            let drawer_r = Rect::new(r.x + list_area_w, ws_y, DRAWER_W, ws_h);
            self.draw_pro_drawer(drawer_r, state, rows);
        }
    }

    fn draw_pro_drawer(&mut self, r: Rect, state: &AppState, rows: &[ProcessRow]) {
        let t = self.theme;
        self.painter.fill_rect(r, t.panel);
        self.painter
            .draw_line(r.x + 0.5, r.y, r.x + 0.5, r.y + r.h, 1.0, t.border);

        let cur = state
            .selected_pid
            .and_then(|pid| rows.iter().find(|x| x.pid == pid))
            .or_else(|| rows.first());

        let Some(row) = cur else {
            self.painter.draw_text(
                "选择进程查看详情",
                r,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
            return;
        };

        let pad = 18.0;
        let iw = r.w - pad * 2.0;
        let mut y = r.y + 18.0;

        // Title + status badge
        self.painter.draw_text(
            &row.name,
            Rect::new(r.x + pad, y, iw - 60.0, 22.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        let status_r = Rect::new(r.x + r.w - pad - 54.0, y, 54.0, 22.0);
        self.painter
            .stroke_rounded_rect(status_r, 6.0, 1.0, t.border_strong);
        self.painter.draw_text(
            if row.is_suspended {
                "已挂起"
            } else {
                "运行中"
            },
            status_r,
            FontStyle::Small,
            TextAlign::Center,
            t.text_2,
        );
        y += 22.0;

        self.painter.draw_text(
            &format!("PID {} · PPID {}", row.pid, row.ppid),
            Rect::new(r.x + pad, y, iw, 18.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_3,
        );
        y += 26.0;

        // 3-column metrics strip
        self.painter
            .draw_line(r.x + pad, y, r.x + r.w - pad, y, 1.0, t.border);
        let prio_label = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .map(|d| priority_label(d.priority_class))
            .unwrap_or("正常");
        let m_w = iw / 3.0;
        for (i, (k, v)) in [
            ("线程", row.threads.to_string()),
            ("句柄", row.handles.to_string()),
            ("优先级", prio_label.to_string()),
        ]
        .iter()
        .enumerate()
        {
            let mx = r.x + pad + i as f32 * m_w;
            self.painter.draw_text(
                k,
                Rect::new(mx, y + 8.0, m_w, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                v,
                Rect::new(mx, y + 25.0, m_w, 20.0),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_1,
            );
        }
        y += 54.0;
        self.painter
            .draw_line(r.x + pad, y, r.x + r.w - pad, y, 1.0, t.border);
        y += 14.0;

        // Command line box + copy button
        self.painter.draw_text(
            "命令行 / 路径",
            Rect::new(r.x + pad, y, 120.0, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let copy_r = Rect::new(r.x + r.w - pad - 42.0, y, 42.0, 18.0);
        self.painter.draw_text(
            "复制",
            copy_r,
            FontStyle::Small,
            TextAlign::Right,
            if copy_r.contains(self.hover_pos.0, self.hover_pos.1) {
                t.text_1
            } else {
                t.text_2
            },
        );
        self.hit_regions.push(HitRegion {
            rect: copy_r,
            action: UiAction::CopyCommandLine,
        });
        y += 22.0;

        let cmd_text = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .map(|d| {
                if !d.command_line.is_empty() {
                    d.command_line.as_str()
                } else if !d.exe_path.is_empty() {
                    d.exe_path.as_str()
                } else {
                    "权限受限，无法读取命令行"
                }
            })
            .unwrap_or("正在读取...");
        let cmd_r = Rect::new(r.x + pad, y, iw, 44.0);
        self.painter.fill_rounded_rect(cmd_r, 8.0, t.subtle);
        self.painter.draw_text(
            cmd_text,
            Rect::new(cmd_r.x + 8.0, cmd_r.y + 4.0, cmd_r.w - 16.0, cmd_r.h - 8.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_2,
        );
        y += 58.0;

        // CPU Core Affinity Matrix (up to 8 visible cores)
        let logical = state
            .latest
            .as_ref()
            .map(|s| s.summary.logical_cpus as usize)
            .unwrap_or(8)
            .clamp(1, 16);
        let core_slots = logical.min(8);
        self.painter.draw_text(
            "核心亲和性",
            Rect::new(r.x + pad, y, 100.0, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            &format!("{} 核可用", logical),
            Rect::new(r.x + r.w - pad - 80.0, y, 80.0, 18.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_3,
        );
        y += 22.0;

        let aff_mask = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .map(|d| d.affinity_mask)
            .unwrap_or(usize::MAX);
        let cols = 4;
        let gap = 6.0;
        let btn_w = (iw - gap * (cols as f32 - 1.0)) / cols as f32;
        for idx in 0..core_slots {
            let col = idx % cols;
            let r_idx = idx / cols;
            let bx = r.x + pad + col as f32 * (btn_w + gap);
            let by = y + r_idx as f32 * 32.0;
            let br = Rect::new(bx, by, btn_w, 26.0);
            let active = (aff_mask & (1usize << idx)) != 0;
            self.painter
                .fill_rounded_rect(br, 6.0, if active { t.ink } else { t.subtle });
            self.painter.draw_text(
                &format!("C{idx}"),
                br,
                FontStyle::SmallMono,
                TextAlign::Center,
                if active { t.ink_inv } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: br,
                action: UiAction::ToggleCoreAffinity(idx),
            });
        }

        // Bottom actions
        let act_y = r.y + r.h - 48.0;
        self.painter.draw_line(
            r.x + pad,
            act_y - 10.0,
            r.x + r.w - pad,
            act_y - 10.0,
            1.0,
            t.border,
        );
        let half_w = (iw - 8.0) * 0.5;
        let prio_r = Rect::new(r.x + pad, act_y, half_w, 32.0);
        let tree_kill_r = Rect::new(r.x + pad + half_w + 8.0, act_y, half_w, 32.0);

        if prio_r.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(prio_r, 8.0, t.hover);
        }
        self.painter
            .stroke_rounded_rect(prio_r, 8.0, 1.0, t.border_strong);
        let is_high = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .is_some_and(|d| d.priority_class == PriorityClass::High);
        self.painter.draw_text(
            if is_high {
                "恢复正常"
            } else {
                "高优先级"
            },
            prio_r,
            FontStyle::Small,
            TextAlign::Center,
            t.text_2,
        );
        self.hit_regions.push(HitRegion {
            rect: prio_r,
            action: UiAction::TogglePrioritySelected,
        });

        let kill_hover = tree_kill_r.contains(self.hover_pos.0, self.hover_pos.1);
        if kill_hover {
            self.painter.fill_rounded_rect(tree_kill_r, 8.0, t.hover);
        }
        self.painter
            .stroke_rounded_rect(tree_kill_r, 8.0, 1.0, t.border_strong);
        self.painter.draw_text(
            "结束进程树",
            tree_kill_r,
            FontStyle::Small,
            TextAlign::Center,
            if kill_hover { t.danger } else { t.text_2 },
        );
        self.hit_regions.push(HitRegion {
            rect: tree_kill_r,
            action: UiAction::EndTreeSelected,
        });
    }

    fn draw_network_tab(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let top_h = 56.0;
        self.painter.draw_line(
            r.x,
            r.y + top_h - 0.5,
            r.x + r.w,
            r.y + top_h - 0.5,
            1.0,
            t.border,
        );

        self.painter.draw_text(
            "端口与网络占用",
            Rect::new(r.x + 22.0, r.y + 10.0, 220.0, 20.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            "在顶部搜索框输入端口号（如 8080）即可瞬间反查进程",
            Rect::new(r.x + 22.0, r.y + 31.0, 420.0, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "IP Helper API",
            Rect::new(r.x + r.w - 130.0, r.y + 18.0, 108.0, 20.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_3,
        );

        let hdr_r = Rect::new(r.x + 22.0, r.y + top_h + 6.0, r.w - 44.0, COLHDR_H);
        let c_proto = 58.0;
        let c_port = 84.0;
        let c_addr = 136.0;
        let c_pid = 72.0;
        let c_act = 104.0;
        let c_name = (hdr_r.w - c_proto - c_port - c_addr - c_pid - c_act).max(110.0);

        let x_proto = hdr_r.x;
        let x_port = x_proto + c_proto;
        let x_addr = x_port + c_port;
        let x_name = x_addr + c_addr;
        let x_pid = x_name + c_name;
        let x_act = x_pid + c_pid;

        self.painter.draw_text(
            "协议",
            Rect::new(x_proto, hdr_r.y, c_proto, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "端口",
            Rect::new(x_port, hdr_r.y, c_port, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "本地地址",
            Rect::new(x_addr, hdr_r.y, c_addr, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "进程",
            Rect::new(x_name, hdr_r.y, c_name, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "PID",
            Rect::new(x_pid, hdr_r.y, c_pid, hdr_r.h),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "操作",
            Rect::new(x_act, hdr_r.y, c_act, hdr_r.h),
            FontStyle::Small,
            TextAlign::Right,
            t.text_3,
        );

        let list_y = hdr_r.y + hdr_r.h + 2.0;
        let list_h = (r.y + r.h - list_y - 8.0).max(1.0);
        self.list_viewport = Rect::new(r.x + 12.0, list_y, r.w - 24.0, list_h);

        let ports: Vec<&ListeningPort> = state.visible_ports();
        if ports.is_empty() {
            self.painter.draw_text(
                "没有匹配的监听端口",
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
        let end_idx = (first_idx + visible_count).min(ports.len());

        for idx in first_idx..end_idx {
            let port = ports[idx];
            let ry = list_y + (idx as f32 * stride) - self.scroll_offset;
            if ry + ROW_H < list_y || ry > list_y + list_h {
                continue;
            }
            let row_r = Rect::new(r.x + 12.0, ry, r.w - 24.0, ROW_H);
            if row_r.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(row_r, 9.0, t.hover);
            }

            let proto_s = match port.protocol {
                PortProtocol::Tcp => "TCP",
                PortProtocol::Udp => "UDP",
            };
            self.painter.draw_text(
                proto_s,
                Rect::new(x_proto, ry, c_proto, ROW_H),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                &format!(":{}", port.local_port),
                Rect::new(x_port, ry, c_port, ROW_H),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                &port.local_addr,
                Rect::new(x_addr, ry, c_addr, ROW_H),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                &port.process_name,
                Rect::new(x_name, ry, c_name, ROW_H),
                FontStyle::Body,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                &port.pid.to_string(),
                Rect::new(x_pid, ry, c_pid, ROW_H),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_3,
            );

            let loc_r = Rect::new(x_act + 12.0, ry + 7.0, 42.0, 24.0);
            let kill_r = Rect::new(x_act + 58.0, ry + 7.0, 42.0, 24.0);
            self.painter.draw_text(
                "定位",
                loc_r,
                FontStyle::Small,
                TextAlign::Center,
                if loc_r.contains(self.hover_pos.0, self.hover_pos.1) {
                    t.text_1
                } else {
                    t.text_2
                },
            );
            self.painter.draw_text(
                "结束",
                kill_r,
                FontStyle::Small,
                TextAlign::Center,
                if kill_r.contains(self.hover_pos.0, self.hover_pos.1) {
                    t.danger
                } else {
                    t.text_3
                },
            );
            self.hit_regions.push(HitRegion {
                rect: loc_r,
                action: UiAction::LocatePortPid(port.pid),
            });
            self.hit_regions.push(HitRegion {
                rect: kill_r,
                action: UiAction::KillPortPid(port.pid),
            });
        }
    }

    fn draw_performance_tab(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let left_w = 204.0;
        let left_r = Rect::new(r.x, r.y, left_w, r.h);
        let right_r = Rect::new(r.x + left_w, r.y, (r.w - left_w).max(1.0), r.h);

        self.painter.draw_line(
            left_r.x + left_r.w - 0.5,
            left_r.y,
            left_r.x + left_r.w - 0.5,
            left_r.y + left_r.h,
            1.0,
            t.border,
        );

        let snap = state.latest.as_ref();
        let cpu_pct = state.cpu_history.latest();
        let mem_pct = state.mem_history.latest();
        let disk_mb = state.disk_history.latest();
        let net_mb = state.net_history.latest();

        let (cpu_sub, mem_sub, disk_sub, net_sub) = if let Some(s) = snap {
            let sm = &s.summary;
            let ghz = if sm.cpu_mhz > 0 {
                format!(
                    "{:.2} GHz · {} 核",
                    sm.cpu_mhz as f32 / 1000.0,
                    sm.logical_cpus
                )
            } else {
                format!("{} 逻辑核", sm.logical_cpus)
            };
            let adapter = if sm.net_adapter_name.is_empty() {
                "网络适配器".to_string()
            } else {
                sm.net_adapter_name.clone()
            };
            (
                ghz,
                format!(
                    "{} / {}",
                    format_gb(sm.memory_used_bytes),
                    format_gb(sm.memory_total_bytes)
                ),
                "进程总 I/O".to_string(),
                adapter,
            )
        } else {
            ("采集中".into(), "--".into(), "--".into(), "--".into())
        };

        let cards = [
            (PerfMetric::Cpu, "CPU", format!("{:.0}%", cpu_pct), cpu_sub),
            (
                PerfMetric::Memory,
                "内存",
                format!("{:.0}%", mem_pct),
                mem_sub,
            ),
            (
                PerfMetric::Disk,
                "磁盘",
                format!("{:.1} MB/s", disk_mb),
                disk_sub,
            ),
            (
                PerfMetric::Network,
                "网络",
                format!("{:.1} MB/s", net_mb),
                net_sub,
            ),
        ];

        let mut cy = left_r.y + 14.0;
        for (metric, title, val, sub) in cards {
            let btn = Rect::new(left_r.x + 12.0, cy, left_r.w - 24.0, 52.0);
            let active = self.active_metric == metric;
            if active {
                self.painter.fill_rounded_rect(btn, 8.0, t.nav_active);
            } else if btn.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(btn, 8.0, t.hover);
            }
            self.painter.draw_text(
                title,
                Rect::new(btn.x + 12.0, btn.y + 8.0, 70.0, 18.0),
                if active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Body
                },
                TextAlign::Left,
                if active { t.text_1 } else { t.text_2 },
            );
            self.painter.draw_text(
                &val,
                Rect::new(btn.x + 84.0, btn.y + 8.0, btn.w - 96.0, 18.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_1,
            );
            self.painter.draw_text(
                &sub,
                Rect::new(btn.x + 12.0, btn.y + 28.0, btn.w - 24.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.hit_regions.push(HitRegion {
                rect: btn,
                action: UiAction::SelectMetric(metric),
            });
            cy += 58.0;
        }

        let pad = 26.0;
        let content_w = (right_r.w - pad * 2.0).max(120.0);
        let (title, big_val, series, max_val, stats) = match self.active_metric {
            PerfMetric::Cpu => {
                let (name, mhz, procs_threads, handles, uptime) = snap
                    .map(|s| {
                        let sm = &s.summary;
                        (
                            if sm.cpu_name.is_empty() {
                                "CPU".into()
                            } else {
                                sm.cpu_name.clone()
                            },
                            if sm.cpu_mhz > 0 {
                                format!("{:.2} GHz", sm.cpu_mhz as f32 / 1000.0)
                            } else {
                                "--".into()
                            },
                            format!("{} / {}", sm.process_count, sm.thread_count),
                            format!("{}", sm.handle_count),
                            format_uptime(sm.uptime_secs),
                        )
                    })
                    .unwrap_or_else(|| {
                        (
                            "CPU".into(),
                            "--".into(),
                            "--".into(),
                            "--".into(),
                            "--".into(),
                        )
                    });
                (
                    format!("CPU · {}", name),
                    format!("{:.1}%", cpu_pct),
                    state.cpu_history.to_vec(),
                    100.0_f32,
                    [
                        ("基准频率", mhz),
                        ("进程 / 线程", procs_threads),
                        ("句柄总数", handles),
                        ("运行时间", uptime),
                    ],
                )
            }
            PerfMetric::Memory => {
                let (used, avail, commit, pct) = snap
                    .map(|s| {
                        let sm = &s.summary;
                        let avail_b = sm.memory_total_bytes.saturating_sub(sm.memory_used_bytes);
                        (
                            format_gb(sm.memory_used_bytes),
                            format_gb(avail_b),
                            format!(
                                "{} / {}",
                                format_gb(sm.memory_committed_bytes),
                                format_gb(sm.memory_commit_limit_bytes)
                            ),
                            format!("{:.1}%", mem_pct),
                        )
                    })
                    .unwrap_or_else(|| ("--".into(), "--".into(), "--".into(), "--".into()));
                let total_lbl = snap
                    .map(|s| format_gb(s.summary.memory_total_bytes))
                    .unwrap_or_else(|| "--".into());
                (
                    format!("内存 · {}", total_lbl),
                    format!("{:.1}%", mem_pct),
                    state.mem_history.to_vec(),
                    100.0_f32,
                    [
                        ("使用中", used),
                        ("可用内存", avail),
                        ("已提交", commit),
                        ("占用率", pct),
                    ],
                )
            }
            PerfMetric::Disk => {
                let series = state.disk_history.to_vec();
                let peak = series.iter().copied().fold(10.0_f32, f32::max) * 1.2;
                let (cur, peak_s, procs, up) = snap
                    .map(|s| {
                        let sm = &s.summary;
                        (
                            format_rate(sm.disk_total_bytes_per_sec),
                            format!("{:.1} MB/s", series.iter().copied().fold(0.0_f32, f32::max)),
                            format!("{}", sm.process_count),
                            format_uptime(sm.uptime_secs),
                        )
                    })
                    .unwrap_or_else(|| ("--".into(), "--".into(), "--".into(), "--".into()));
                (
                    "磁盘 · 系统总吞吐".to_string(),
                    format!("{:.1} MB/s", disk_mb),
                    series,
                    peak,
                    [
                        ("当前速率", cur),
                        ("60s 峰值", peak_s),
                        ("活跃进程", procs),
                        ("运行时间", up),
                    ],
                )
            }
            PerfMetric::Network => {
                let series = state.net_history.to_vec();
                let peak = series.iter().copied().fold(5.0_f32, f32::max) * 1.2;
                let (adapter, rx, tx, peak_s) = snap
                    .map(|s| {
                        let sm = &s.summary;
                        (
                            if sm.net_adapter_name.is_empty() {
                                "网络".into()
                            } else {
                                sm.net_adapter_name.clone()
                            },
                            format_rate(sm.net_rx_bytes_per_sec),
                            format_rate(sm.net_tx_bytes_per_sec),
                            format!("{:.1} MB/s", series.iter().copied().fold(0.0_f32, f32::max)),
                        )
                    })
                    .unwrap_or_else(|| ("网络".into(), "--".into(), "--".into(), "--".into()));
                (
                    format!("网络 · {}", adapter),
                    format!("{:.1} MB/s", net_mb),
                    series,
                    peak,
                    [
                        ("接收", rx),
                        ("发送", tx),
                        ("60s 峰值", peak_s),
                        ("采集方式", "IP Helper".into()),
                    ],
                )
            }
        };

        self.painter.draw_text(
            &title,
            Rect::new(right_r.x + pad, right_r.y + 22.0, content_w - 130.0, 24.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            "60 秒定长环形缓冲 · 按需局部重绘",
            Rect::new(right_r.x + pad, right_r.y + 46.0, content_w - 130.0, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            &big_val,
            Rect::new(
                right_r.x + pad + content_w - 130.0,
                right_r.y + 22.0,
                130.0,
                32.0,
            ),
            FontStyle::KpiValue,
            TextAlign::Right,
            t.text_1,
        );

        let chart_box = Rect::new(right_r.x + pad, right_r.y + 82.0, content_w, 260.0);
        self.painter.fill_rounded_rect(chart_box, 12.0, t.panel);
        self.painter
            .stroke_rounded_rect(chart_box, 12.0, 1.0, t.border);

        let fill_color = D2D1_COLOR_F {
            r: t.ink.r,
            g: t.ink.g,
            b: t.ink.b,
            a: if t.mode == ThemeMode::Dark {
                0.11
            } else {
                0.065
            },
        };
        let inner_chart = Rect::new(
            chart_box.x + 12.0,
            chart_box.y + 10.0,
            (chart_box.w - 24.0).max(1.0),
            (chart_box.h - 20.0).max(1.0),
        );
        self.painter
            .draw_area_chart(inner_chart, &series, max_val, t.ink, fill_color, t.border);

        let stats_y = chart_box.y + chart_box.h + 24.0;
        let cell_w = content_w / 4.0;
        for (i, (k, v)) in stats.iter().enumerate() {
            let cx = right_r.x + pad + i as f32 * cell_w;
            self.painter
                .draw_line(cx, stats_y, cx + cell_w - 16.0, stats_y, 1.0, t.border);
            self.painter.draw_text(
                k,
                Rect::new(cx, stats_y + 10.0, cell_w - 16.0, 18.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                v,
                Rect::new(cx, stats_y + 30.0, cell_w - 16.0, 22.0),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_1,
            );
        }
    }

    fn draw_startup_tab(&mut self, r: Rect) {
        let t = self.theme;
        let top_h = 56.0;
        self.painter.draw_line(
            r.x,
            r.y + top_h - 0.5,
            r.x + r.w,
            r.y + top_h - 0.5,
            1.0,
            t.border,
        );

        let enabled_cnt = self.startups.iter().filter(|s| s.enabled).count();
        self.painter.draw_text(
            "开机启动项",
            Rect::new(r.x + 22.0, r.y + 10.0, 220.0, 20.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            "统一管理注册表 Run 与启动目录（非破坏性开关）",
            Rect::new(r.x + 22.0, r.y + 31.0, 420.0, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            &format!("{} / {} 已启用", enabled_cnt, self.startups.len()),
            Rect::new(r.x + r.w - 150.0, r.y + 18.0, 128.0, 20.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_2,
        );

        let hdr_r = Rect::new(r.x + 22.0, r.y + top_h + 6.0, r.w - 44.0, COLHDR_H);
        let c_src = 104.0;
        let c_sw = 64.0;
        let c_name = 190.0;
        let c_cmd = (hdr_r.w - c_name - c_src - c_sw).max(120.0);

        let x_name = hdr_r.x;
        let x_cmd = x_name + c_name;
        let x_src = x_cmd + c_cmd;
        let x_sw = x_src + c_src;

        self.painter.draw_text(
            "应用",
            Rect::new(x_name, hdr_r.y, c_name, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "命令行 / 路径",
            Rect::new(x_cmd, hdr_r.y, c_cmd, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "来源",
            Rect::new(x_src, hdr_r.y, c_src, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "状态",
            Rect::new(x_sw, hdr_r.y, c_sw, hdr_r.h),
            FontStyle::Small,
            TextAlign::Right,
            t.text_3,
        );

        let list_y = hdr_r.y + hdr_r.h + 2.0;
        let list_h = (r.y + r.h - list_y - 8.0).max(1.0);
        self.list_viewport = Rect::new(r.x + 12.0, list_y, r.w - 24.0, list_h);

        if self.startups.is_empty() {
            self.painter.draw_text(
                "未发现开机启动项",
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
        let end_idx = (first_idx + visible_count).min(self.startups.len());

        for idx in first_idx..end_idx {
            let item = &self.startups[idx];
            let ry = list_y + (idx as f32 * stride) - self.scroll_offset;
            if ry + ROW_H < list_y || ry > list_y + list_h {
                continue;
            }
            let row_r = Rect::new(r.x + 12.0, ry, r.w - 24.0, ROW_H);
            if row_r.contains(self.hover_pos.0, self.hover_pos.1) {
                self.painter.fill_rounded_rect(row_r, 9.0, t.hover);
            }

            let src_label = match item.source {
                StartupSource::RegistryCurrentUser => "HKCU\\Run",
                StartupSource::RegistryLocalMachine => "HKLM\\Run",
                StartupSource::StartupFolder => "启动目录",
            };

            self.painter.draw_text(
                &item.name,
                Rect::new(x_name, ry, c_name - 12.0, ROW_H),
                FontStyle::BodyMedium,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                &item.command,
                Rect::new(x_cmd, ry, c_cmd - 12.0, ROW_H),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                src_label,
                Rect::new(x_src, ry, c_src, ROW_H),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );

            let sw_r = Rect::new(x_sw + c_sw - 32.0, ry + 11.0, 32.0, 16.0);
            self.painter.fill_rounded_rect(
                sw_r,
                8.0,
                if item.enabled { t.ink } else { t.border_strong },
            );
            let knob_cx = if item.enabled {
                sw_r.x + sw_r.w - 8.0
            } else {
                sw_r.x + 8.0
            };
            self.painter
                .fill_circle(knob_cx, sw_r.y + 8.0, 6.0, t.ink_inv);
            self.hit_regions.push(HitRegion {
                rect: Rect::new(x_sw, ry, c_sw, ROW_H),
                action: UiAction::ToggleStartup(idx),
            });
        }
    }
}

fn priority_label(p: PriorityClass) -> &'static str {
    match p {
        PriorityClass::Idle => "低",
        PriorityClass::BelowNormal => "低于正常",
        PriorityClass::Normal => "正常",
        PriorityClass::AboveNormal => "高于正常",
        PriorityClass::High => "高",
        PriorityClass::Realtime => "实时",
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
