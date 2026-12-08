//! Direct2D/DirectWrite UI and `taffy` Flexbox layout engine for Velt.
//!
//! Renders the main window, virtualized tables, performance charts, and floating pill
//! with hardware-first Direct2D and automatic software rasterization fallback.

pub mod menu;
pub mod painter;
pub mod pill;
pub mod theme;

#[cfg(test)]
mod allocation_tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use painter::{ChartColors, FontStyle, Painter, Rect, RenderPreference, SidebarIcon, TextAlign};
use taffy::prelude::*;
use theme::{AccentColor, MetricKind, Theme, ThemeMode};
use velt_core::{
    CloseBehavior, HistoryPoint, IconCache, ListeningPort, MemoryCleanLogEntry, MemoryCleanTargets,
    MemoryOverview, ModuleInfo, ONE_DAY_SECS, PortProtocol, PriorityClass, ProcessDetail,
    ProcessEnvInfo, ProcessHandleItem, RuleAction, SEVEN_DAYS_SECS, ServiceInfo, ServiceStartType,
    ServiceStatus, SessionState, SignatureStatus, StartupItem, StartupSource, ThreadInfo,
    ThreadState, TrustReport, UserSession, WaitChainReport, WatchdogRule, format_filetime_local,
    format_freed_bytes, format_process_uptime, format_unix_local, now_unix_secs, summarize_history,
};
use velt_state::{
    AppState, DrawerTab, LifecycleState, ProcessFilter, ProcessListItem, ProcessRow, SortColumn,
    UserSessionRow, ViewMode,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Processes,
    Performance,
    Startup,
    Users,
    Services,
    Hunter,
    MemoryCleaner,
    Settings,
}

impl ActiveTab {
    fn title(self) -> &'static str {
        match self {
            Self::Processes => "进程",
            Self::Performance => "性能",
            Self::Startup => "启动应用",
            Self::Users => "用户",
            Self::Services => "服务",
            Self::Hunter => "占用与端口",
            Self::MemoryCleaner => "内存清理",
            Self::Settings => "设置",
        }
    }

    pub fn nav_index(self) -> usize {
        match self {
            Self::Processes => 0,
            Self::Performance => 1,
            Self::Startup => 2,
            Self::Users => 3,
            Self::Services => 4,
            Self::Hunter => 5,
            Self::MemoryCleaner => 6,
            Self::Settings => 7,
        }
    }

    pub fn from_nav_index(idx: u8) -> Self {
        match idx {
            1 => Self::Performance,
            2 => Self::Startup,
            3 => Self::Users,
            4 => Self::Services,
            5 => Self::Hunter,
            6 => Self::MemoryCleaner,
            7 => Self::Settings,
            _ => Self::Processes,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HunterMode {
    File,
    Port,
}

#[derive(Debug, Clone)]
pub struct HunterLockRow {
    pub pid: u32,
    pub process_name: String,
    pub service_name: String,
    pub app_type: &'static str,
    pub is_suspended: bool,
    pub exe_path: String,
    pub matched_target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfMetric {
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryMetric {
    Cpu,
    Memory,
    Disk,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AffinityPreset {
    All,
    PCores,
    ECores,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest_tag: String,
    },
    Available {
        latest_tag: String,
        html_url: String,
        download_url: Option<String>,
        summary: String,
    },
    Downloading {
        latest_tag: String,
    },
    ReadyToRestart {
        latest_tag: String,
    },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortKey {
    pub protocol: PortProtocol,
    pub local_addr: Arc<str>,
    pub local_port: u16,
    pub pid: u32,
}

impl PortKey {
    pub fn from_port(port: &ListeningPort) -> Self {
        Self {
            protocol: port.protocol,
            local_addr: Arc::<str>::from(port.local_addr.as_str()),
            local_port: port.local_port,
            pid: port.pid,
        }
    }

    pub fn matches(&self, port: &ListeningPort) -> bool {
        self.protocol == port.protocol
            && self.local_addr.as_ref() == port.local_addr.as_str()
            && self.local_port == port.local_port
            && self.pid == port.pid
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    None,
    SelectTab(ActiveTab),
    SelectMetric(PerfMetric),
    SelectNetAdapter(Option<u64>),
    SelectGpu(Option<u64>),
    SelectDisk(Option<usize>),
    SetMode(ViewMode),
    SetFilter(ProcessFilter),
    ToggleTreeView,
    ToggleCategory(velt_core::ProcessCategory),
    ToggleCpuGrid,
    SetCpuGrid(bool),
    SetHunterMode(HunterMode),
    FocusHunterInput,
    RunHunterFileCheck,
    ClearHunterFile,
    PickHunterFiles,
    PickHunterFolder,
    AddStartupItem,
    DeleteStartupItem(Arc<str>),
    RunHunterPortQuery,
    SelectQuickPort(u16),
    ClearHunterPort,
    CopyHunterPortAddress(PortKey),
    CycleSort,
    SortBy(SortColumn),
    TogglePause,
    EndSelected,
    SelectProcess(u32),
    ToggleExpandPid(u32),
    SetDrawerTab(DrawerTab),
    SuspendThread(u32),
    ResumeThread(u32),
    CloseDrawer,
    ToggleDrawer,
    FocusCustomAccentInput,
    ApplyCustomAccent,
    JumpSettingsSection(usize),
    ToggleSuspendSelected,
    OpenSelectedLocation,
    EndTreeSelected,
    JumpToPpid(u32),
    SetPrioritySelected(PriorityClass),
    ToggleCoreAffinity(usize),
    SetAffinityPreset(AffinityPreset),
    CopyCommandLine,
    OpenProInspectorPid(u32),
    EndProcessPid(u32),
    KillProcessTreePid(u32),
    ToggleSuspendPid(u32),
    SetProcessPriorityPid(u32, PriorityClass),
    OpenProcessLocationPid(u32),
    CopyProcessPathPid(u32),
    CopyProcessPid(u32),
    SetEfficiencyModePid(u32, bool),
    EmptyWorkingSetPid(u32),
    WriteMinidumpPid(u32),
    AnalyzeWaitChainPid(u32),
    CloseWaitChainModal,
    ToggleStartup(Arc<str>),
    OpenStartupLocation(Arc<str>),
    CopyStartupCommand(Arc<str>),
    DisconnectSession(u32),
    LogoffSession(u32),
    ToggleService(Arc<str>),
    RestartService(Arc<str>),
    CopyServiceName(Arc<str>),
    LocatePortPid(u32),
    KillPortPid(u32),
    SetThemeDark(bool),
    SetAccentColor(u8),
    SetRowDensity(u8),
    SetFontScalePct(u8),
    SetSampleInterval(u64),
    SetCloseBehavior(CloseBehavior),
    CloseModalCancel,
    CloseModalToggleRemember,
    CloseModalMinimizeToTray,
    CloseModalExit,
    ToggleFloatingPill,
    SetFloatingPillStyle(u8),
    SetFloatingPillOpacity(u8),
    ToggleFloatingPillShowCpu,
    ToggleFloatingPillShowMem,
    ToggleFloatingPillShowNet,
    ToggleFloatingPillShowGpu,
    ToggleFloatingPillShowBars,
    ToggleFloatingPillLocked,
    ToggleFloatingPillSnapEdge,
    ToggleFloatingPillAutoHide,
    ToggleDockToTaskbar,
    SetPillTaskbarSide(u8),
    ToggleIfeo,
    ToggleCpuUseUtility,
    StartWindowSpy,
    ToggleWindowTopmostPid(u32),
    CenterWindowPid(u32),
    DisconnectHunterTcp(PortKey),
    FlushDnsCache,
    SetHistoryWindow7d(bool),
    TogglePinHistoryPoint,
    SetHistoryMetric(HistoryMetric),
    ToggleLaunchAtStartup,
    ToggleAlwaysOnTop,
    CycleDefaultTab,
    SetTrayIconStyle(u8),
    ToggleMemTarget(usize),
    ApplyMemPreset(u8),
    CleanMemoryCustom,
    OpenMemoryCleanerTab,
    ToggleColMenu,
    ToggleProcCol(usize),
    RequestElevation,
    SetRenderPref(RenderPreference),
    SetMemoryCleanMode(bool),
    CleanSystemMemory,
    SetAutoCleanThreshold(Option<u8>),
    SetAutoCleanInterval(Option<u16>),
    OpenRunModal,
    CloseRunModal,
    SubmitRunModal,
    ToggleRunAsAdmin,
    FocusRunInput,
    FocusSearch,
    JumpPerfMetric(PerfMetric),
    ClearSearch,
    CloseContextMenu,
    OpenPalette,
    ClosePalette,
    ClearPaletteInput,
    ExecutePaletteIdx(usize),
    ToggleRule(usize),
    DeleteRule(usize),
    AddRule,
    CycleRuleAction,
    FocusRuleInput,
    ToggleAutoCheckUpdate,
    ToggleAutoUpdate,
    CheckForUpdates,
    InstallUpdate,
    OpenReleasePage,
    WinMinimize,
    WinMaximize,
    WinClose,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoubleClickAction {
    ToggleExpandGroup(u32),
    ToggleTreeNode(u32),
    OpenProInspector(u32),
}

#[derive(Debug, Clone)]
enum ContextTarget {
    Process {
        pid: u32,
        has_children: bool,
        is_expanded: bool,
        is_suspended: bool,
        has_exe: bool,
        has_window: bool,
    },
    Service {
        name: Arc<str>,
        running: bool,
    },
    Startup {
        id: Arc<str>,
        enabled: bool,
        has_cmd: bool,
        can_delete: bool,
    },
    UserSession {
        session_id: u32,
    },
    HunterPort {
        key: PortKey,
        is_tcp: bool,
    },
}

#[derive(Debug, Clone)]
struct ContextMenuItem {
    label: &'static str,
    hint: &'static str,
    enabled: bool,
    danger: bool,
    separator_before: bool,
    action: UiAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ContextAnchor {
    ProcessPid(u32),
    ServiceName(String),
    StartupId(String),
    UserSession(u32),
    HunterPort(PortKey),
}

#[derive(Debug, Default)]
struct ContextMenuState {
    open: bool,
    x: f32,
    y: f32,
    title: String,
    anchor: Option<ContextAnchor>,
    items: Vec<ContextMenuItem>,
}

#[derive(Debug, Clone)]
struct HitRegion {
    rect: Rect,
    action: UiAction,
}

#[derive(Debug, Clone)]
struct DoubleClickRegion {
    rect: Rect,
    action: DoubleClickAction,
}

#[derive(Debug, Clone)]
struct RClickRegion {
    rect: Rect,
    title: Range<usize>,
    target: ContextTarget,
}

type MetricCards = [(PerfMetric, &'static str, String, String); 6];
type MetricText = (String, String, f32, [(&'static str, String); 4]);
type PaletteCache = RefCell<(u64, String, Arc<[(String, String, String)]>)>;

/// Top-level Direct2D UI controller managing tabs, hit-testing, scroll state, and overlays.
pub struct VeltUi {
    perf_text_key: Option<(u64, PerfMetric, bool, usize, u64)>,
    perf_cards: Option<MetricCards>,
    cpu_labels: (String, String),
    process_time_key: Option<(i64, u64)>,
    process_time_text: String,
    palette_cache: PaletteCache,
    perf_text: Option<MetricText>,
    kpi_key: Option<u64>,
    kpi_text: [(String, String); 4],
    pub theme: Theme,
    pub active_tab: ActiveTab,
    pub page_generation: u64,
    pub active_metric: PerfMetric,
    pub cpu_grid_mode: bool,
    pub search_focused: bool,
    pub search_caret: usize,
    pub search_sel_anchor: Option<usize>,
    pub search_dragging: bool,
    pub text_selected_all: bool,
    pub caret_visible: bool,
    pub scroll_offset: f32,
    pub scroll_target: f32,
    pub hover_pos: (f32, f32),
    pub mouse_down: bool,
    pub width: f32,
    pub height: f32,
    pub status_toast: Option<String>,
    pub selected_detail: Option<ProcessDetail>,
    pub detail_loading: bool,
    pub selected_env: Option<ProcessEnvInfo>,
    pub selected_trust: Option<(u32, TrustReport)>,
    pub wait_chain_modal: Option<WaitChainReport>,
    pub close_modal_open: bool,
    pub close_modal_remember: bool,
    pub selected_threads: Vec<ThreadInfo>,
    pub selected_handles: Vec<ProcessHandleItem>,
    pub selected_modules: Vec<ModuleInfo>,
    pub startups: Vec<StartupItem>,
    startup_id_keys: Vec<Arc<str>>,
    pub services: Vec<ServiceInfo>,
    service_name_keys: Vec<Arc<str>>,
    port_addr_cache: Vec<Arc<str>>,
    pub sessions: Vec<UserSession>,
    pub ifeo_enabled: bool,
    pub is_elevated: bool,
    pub close_behavior: CloseBehavior,
    pub floating_pill_enabled: bool,
    pub floating_pill_style: u8,
    pub floating_pill_opacity: u8,
    pub floating_pill_show_cpu: bool,
    pub floating_pill_show_mem: bool,
    pub floating_pill_show_net: bool,
    pub floating_pill_show_gpu: bool,
    pub floating_pill_show_bars: bool,
    pub floating_pill_locked: bool,
    pub floating_pill_snap_edge: bool,
    pub floating_pill_auto_hide_fullscreen: bool,
    pub dock_to_taskbar: bool,
    pub pill_taskbar_side: u8,
    pub launch_at_startup: bool,
    pub always_on_top: bool,
    pub default_tab: u8,
    pub tray_icon_style: u8,
    pub accent_color: AccentColor,
    pub custom_accent_hex: Option<u32>,
    pub custom_accent_input: String,
    pub custom_accent_focused: bool,
    pub settings_category: usize,
    pub row_density: u8,
    pub font_scale_pct: u8,
    pub sample_interval_ms: u64,
    pub cpu_use_utility: bool,
    pub mem_clean_deep: bool,
    pub mem_targets: MemoryCleanTargets,
    pub memory_overview: MemoryOverview,
    pub mem_clean_logs: Vec<MemoryCleanLogEntry>,
    pub mem_session_freed_bytes: u64,
    pub mem_last_freed_bytes: Option<u64>,
    pub last_mem_clean_summary: Option<String>,
    pub auto_clean_mem_threshold: Option<u8>,
    pub auto_clean_interval_mins: Option<u16>,
    pub history_points: Arc<[HistoryPoint]>,
    history_cache_key: Option<(usize, u64, bool, HistoryMetric)>,
    history_revision: u64,
    history_start: usize,
    history_summary: velt_core::HistorySummary,
    history_cpu: Vec<f32>,
    history_mem: Vec<f32>,
    history_max: f32,
    history_summary_text: [String; 4],
    history_top_header: String,
    #[cfg(test)]
    history_chart_bottom_y: f32,
    #[cfg(test)]
    history_stats_top_y: f32,
    #[cfg(test)]
    history_stats_bottom_y: f32,
    #[cfg(test)]
    history_top_row_y: f32,
    history_point_key: Option<(u64, usize)>,
    history_top_text: [(String, String); 5],
    history_plot: Rect,
    pub history_window_7d: bool,
    pub history_metric: HistoryMetric,
    pub history_pinned_idx: Option<usize>,
    pub auto_check_update: bool,
    pub auto_update: bool,
    pub update_status: UpdateStatus,
    pub col_menu_open: bool,
    col_menu_anchor: Rect,
    pub show_col_status: bool,
    pub show_col_gpu: bool,
    pub show_col_disk: bool,
    pub show_col_net: bool,
    pub show_col_threads: bool,
    pub drawer_width: f32,
    pub run_modal_open: bool,
    pub run_input: String,
    pub run_as_admin: bool,
    pub run_input_focused: bool,
    pub palette_open: bool,
    pub palette_input: String,
    pub palette_selected: usize,
    pub rules: Vec<WatchdogRule>,
    pub rule_input: String,
    pub rule_input_focused: bool,
    pub rule_action_idx: usize,
    pub hunter_mode: HunterMode,
    pub hunter_file_input: String,
    pub hunter_file_focused: bool,
    pub hunter_queried_path: Option<String>,
    pub hunter_selected_summary: Option<String>,
    pub hunter_lockers: Vec<HunterLockRow>,
    pub hunter_error: Option<String>,
    pub hunter_port_input: String,
    pub hunter_port_focused: bool,
    pub icon_cache: IconCache,
    painter: Painter,
    fmt_buf: String,
    label_buf: String,
    context_titles: String,
    hit_regions: Vec<HitRegion>,
    dbl_regions: Vec<DoubleClickRegion>,
    rclick_regions: Vec<RClickRegion>,
    text_input_rects: Vec<Rect>,
    pending_icons: Vec<String>,
    pending_icon_set: HashSet<String>,
    icon_key: String,
    proc_cache_key: Option<(u64, ViewMode, ProcessFilter, SortColumn, bool, bool, String)>,
    cached_proc_items: Vec<ProcessListItem>,
    port_cache_key: Option<(u64, String)>,
    cached_ports: Vec<usize>,
    subbar_counts_key: Option<u64>,
    cached_subbar_counts: (bool, usize, usize, usize, usize, usize),
    svc_cache_key: Option<(usize, String)>,
    cached_svc_indices: Vec<usize>,
    cached_svc_running: usize,
    startup_exes: Vec<String>,
    startup_enabled: usize,
    process_indices: HashMap<u32, usize>,
    process_index_rev: u64,
    user_cache_key: Option<(u64, usize, String)>,
    cached_users: Vec<UserSessionRow>,
    layout_cache_key: Option<(u32, u32)>,
    shell_tree: TaffyTree<()>,
    shell_nodes: [NodeId; 5],
    cached_shell_layout: (Rect, Rect, Rect),
    last_hover_action: UiAction,
    last_hover_row: Option<isize>,
    selected_row_key: Option<(u64, Option<u32>)>,
    selected_row_index: Option<usize>,
    header_rect: Rect,
    search_rect: Rect,
    search_text_rect: Rect,
    search_text_overflow: Cell<f32>,
    #[cfg(test)]
    header_control_rects: Vec<Rect>,
    #[cfg(test)]
    sidebar_nav_rects: Vec<(ActiveTab, Rect, Rect)>,
    #[cfg(test)]
    net_stats_bottom_y: f32,
    #[cfg(test)]
    net_adapter_panel_y: f32,
    list_viewport: Rect,
    list_content_h: f32,
    col_widths: [[Option<f32>; 8]; 5],
    col_dividers: Vec<ColDivider>,
    drawer_edge_x: Option<(f32, f32, f32)>,
    drawer_panel_rect: Rect,
    resize_drag: Option<ResizeDrag>,
    drawer_viewport: Rect,
    drawer_content_h: f32,
    drawer_scroll_offset: f32,
    drawer_scroll_target: f32,
    scrollbar_thumb: Rect,
    scrollbar_dragging: bool,
    scrollbar_drag_offset: f32,
    context_menu: ContextMenuState,
    context_menu_scroll: f32,
    pub window_focused: bool,
    active_ime_pos: Cell<Option<(f32, f32)>>,
    pub history_hover_idx: Option<usize>,
    pub drawer_open: bool,
    drawer_progress: f32,
    dock_progress: f32,
    modal_progress: f32,
    palette_progress: f32,
    menu_progress: f32,
    toast_alpha: f32,
    toast_hold_ticks: u16,
    nav_indicator_y: Option<f32>,
    dtab_indicator_x: f32,
    hunter_seg_x: f32,
    cpu_seg_x: f32,
    mem_seg_x: f32,
    history_seg_x: f32,
    filter_underline_x: Option<f32>,
    filter_underline_w: Option<f32>,
    filter_underline_target: (f32, f32),
    settings_anchor_x: Option<f32>,
    settings_anchor_target: f32,
    anim_kpi_pct: [f32; 4],
    kpi_pct_targets: [f32; 4],
    anim_mem_comp: [f32; 2],
    mem_comp_targets: [f32; 2],
    switch_anim: [f32; 24],
    switch_targets: [f32; 24],
    switch_init: [bool; 24],
    switch_counter: usize,
    tab_fade: f32,
    last_tick: Option<Instant>,
}

const SIDEBAR_W: f32 = 194.0;
const HEADER_H: f32 = 44.0;
const PAGE_HEADER_H: f32 = 54.0;
const KPI_H: f32 = 80.0;
const SUBBAR_H: f32 = 40.0;
const COLHDR_H: f32 = 30.0;
const DRAWER_W: f32 = 380.0;

#[inline]
fn safe_clamp(val: f32, lo: f32, hi: f32) -> f32 {
    if hi <= lo { lo } else { val.clamp(lo, hi) }
}

#[derive(Debug, Clone, Copy)]
struct ColSide {
    col_idx: usize,
    default_w: f32,
    min_w: f32,
    max_w: f32,
}

#[derive(Debug, Clone, Copy)]
struct ColSideDrag {
    col_idx: usize,
    start_w: f32,
    min_w: f32,
    max_w: f32,
}

#[derive(Debug, Clone, Copy)]
struct ColDivider {
    x: f32,
    y0: f32,
    y1: f32,
    table_id: u8,
    left: Option<ColSide>,
    right: Option<ColSide>,
}

#[derive(Debug, Clone, Copy)]
enum ResizeDrag {
    Column {
        table_id: u8,
        start_x: f32,
        left: Option<ColSideDrag>,
        right: Option<ColSideDrag>,
    },
    Drawer {
        start_x: f32,
        start_w: f32,
    },
}
const MENU_W: f32 = 214.0;
const MENU_ITEM_H: f32 = 30.0;

impl VeltUi {
    pub fn new(dpi: u32) -> windows_core::Result<Self> {
        Self::new_with_font_scale(dpi, 100)
    }

    pub fn new_with_font_scale(dpi: u32, font_scale_pct: u8) -> windows_core::Result<Self> {
        let clamped_scale = match font_scale_pct {
            95 | 100 | 110 => font_scale_pct,
            _ => 100,
        };
        let mut shell_tree = TaffyTree::new();
        let shell_nodes = (|| -> Result<_, taffy::TaffyError> {
            let sidebar = shell_tree.new_leaf(Style {
                size: Size {
                    width: length(SIDEBAR_W),
                    height: percent(1.0_f32),
                },
                flex_shrink: 0.0,
                ..Default::default()
            })?;
            let header = shell_tree.new_leaf(Style {
                size: Size {
                    width: percent(1.0_f32),
                    height: length(HEADER_H),
                },
                flex_shrink: 0.0,
                ..Default::default()
            })?;
            let body = shell_tree.new_leaf(Style {
                flex_grow: 1.0,
                size: Size {
                    width: percent(1.0_f32),
                    height: auto(),
                },
                ..Default::default()
            })?;
            let main = shell_tree.new_with_children(
                Style {
                    flex_direction: FlexDirection::Column,
                    flex_grow: 1.0,
                    size: Size {
                        width: auto(),
                        height: percent(1.0_f32),
                    },
                    ..Default::default()
                },
                &[header, body],
            )?;
            let root = shell_tree.new_with_children(
                Style {
                    flex_direction: FlexDirection::Row,
                    size: Size {
                        width: percent(1.0_f32),
                        height: percent(1.0_f32),
                    },
                    ..Default::default()
                },
                &[sidebar, main],
            )?;
            Ok([root, sidebar, main, header, body])
        })()
        .map_err(|_| windows_core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
        Ok(Self {
            shell_tree,
            shell_nodes,
            perf_text_key: None,
            perf_cards: None,
            perf_text: None,
            cpu_labels: (String::new(), String::new()),
            process_time_key: None,
            process_time_text: String::new(),
            palette_cache: RefCell::new((u64::MAX, String::new(), Arc::from([]))),
            kpi_key: None,
            kpi_text: std::array::from_fn(|_| (String::new(), String::new())),
            theme: Theme::light(),
            active_tab: ActiveTab::Processes,
            page_generation: 0,
            active_metric: PerfMetric::Cpu,
            cpu_grid_mode: false,
            search_focused: false,
            search_caret: 0,
            search_sel_anchor: None,
            search_dragging: false,
            text_selected_all: false,
            scroll_offset: 0.0,
            scroll_target: 0.0,
            hover_pos: (-1.0, -1.0),
            mouse_down: false,
            width: 1240.0,
            height: 780.0,
            status_toast: None,
            selected_detail: None,
            detail_loading: false,
            selected_env: None,
            selected_trust: None,
            wait_chain_modal: None,
            close_modal_open: false,
            close_modal_remember: false,
            selected_threads: Vec::new(),
            selected_handles: Vec::new(),
            selected_modules: Vec::new(),
            startups: Vec::new(),
            startup_id_keys: Vec::new(),
            services: Vec::new(),
            service_name_keys: Vec::new(),
            port_addr_cache: Vec::new(),
            sessions: Vec::new(),
            ifeo_enabled: false,
            is_elevated: false,
            close_behavior: CloseBehavior::Ask,
            floating_pill_enabled: false,
            floating_pill_style: 0,
            floating_pill_opacity: 100,
            floating_pill_show_cpu: true,
            floating_pill_show_mem: true,
            floating_pill_show_net: true,
            floating_pill_show_gpu: true,
            floating_pill_show_bars: true,
            floating_pill_locked: false,
            floating_pill_snap_edge: true,
            floating_pill_auto_hide_fullscreen: true,
            dock_to_taskbar: false,
            pill_taskbar_side: 0,
            launch_at_startup: false,
            always_on_top: false,
            default_tab: 0,
            tray_icon_style: 1,
            accent_color: AccentColor::Mono,
            custom_accent_hex: None,
            custom_accent_input: "#2563EB".to_owned(),
            custom_accent_focused: false,
            settings_category: 0,
            row_density: 1,
            font_scale_pct: clamped_scale,
            sample_interval_ms: 1000,
            cpu_use_utility: false,
            mem_clean_deep: false,
            mem_targets: MemoryCleanTargets::gentle(),
            memory_overview: MemoryOverview::default(),
            mem_clean_logs: Vec::new(),
            mem_session_freed_bytes: 0,
            mem_last_freed_bytes: None,
            last_mem_clean_summary: None,
            auto_clean_mem_threshold: None,
            auto_clean_interval_mins: None,
            history_points: Arc::from([]),
            history_cache_key: None,
            history_revision: 0,
            history_start: 0,
            history_summary: Default::default(),
            history_cpu: Vec::new(),
            history_mem: Vec::new(),
            history_max: 100.0,
            history_summary_text: std::array::from_fn(|_| String::new()),
            history_top_header: String::with_capacity(48),
            #[cfg(test)]
            history_chart_bottom_y: 0.0,
            #[cfg(test)]
            history_stats_top_y: 0.0,
            #[cfg(test)]
            history_stats_bottom_y: 0.0,
            #[cfg(test)]
            history_top_row_y: 0.0,
            history_point_key: None,
            history_top_text: std::array::from_fn(|_| (String::new(), String::new())),
            history_plot: Rect::default(),
            history_window_7d: false,
            history_metric: HistoryMetric::Cpu,
            history_pinned_idx: None,
            col_menu_open: false,
            col_menu_anchor: Rect::default(),
            show_col_status: true,
            show_col_gpu: false,
            show_col_disk: true,
            show_col_net: false,
            show_col_threads: false,
            drawer_width: DRAWER_W,
            run_modal_open: false,
            run_input: String::new(),
            run_as_admin: false,
            run_input_focused: false,
            palette_open: false,
            palette_input: String::new(),
            palette_selected: 0,
            rules: Vec::new(),
            rule_input: String::new(),
            rule_input_focused: false,
            rule_action_idx: 0,
            hunter_mode: HunterMode::File,
            hunter_file_input: String::new(),
            hunter_file_focused: false,
            hunter_queried_path: None,
            hunter_selected_summary: None,
            hunter_lockers: Vec::new(),
            hunter_error: None,
            hunter_port_input: String::new(),
            hunter_port_focused: false,
            icon_cache: IconCache::new(),
            painter: Painter::new(dpi, clamped_scale)?,
            fmt_buf: String::with_capacity(256),
            label_buf: String::with_capacity(256),
            context_titles: String::with_capacity(2048),
            hit_regions: Vec::with_capacity(180),
            auto_check_update: true,
            auto_update: false,
            update_status: UpdateStatus::Idle,
            dbl_regions: Vec::with_capacity(64),
            rclick_regions: Vec::with_capacity(64),
            text_input_rects: Vec::with_capacity(8),
            pending_icons: Vec::new(),
            pending_icon_set: HashSet::new(),
            icon_key: String::with_capacity(260),
            proc_cache_key: None,
            cached_proc_items: Vec::new(),
            port_cache_key: None,
            cached_ports: Vec::new(),
            subbar_counts_key: None,
            cached_subbar_counts: (false, 0, 0, 0, 0, 0),
            svc_cache_key: None,
            cached_svc_indices: Vec::new(),
            cached_svc_running: 0,
            startup_exes: Vec::new(),
            startup_enabled: 0,
            process_indices: HashMap::new(),
            process_index_rev: u64::MAX,
            user_cache_key: None,
            cached_users: Vec::new(),
            layout_cache_key: None,
            cached_shell_layout: (Rect::default(), Rect::default(), Rect::default()),
            last_hover_action: UiAction::None,
            last_hover_row: None,
            selected_row_key: None,
            selected_row_index: None,
            header_rect: Rect::default(),
            search_rect: Rect::default(),
            search_text_rect: Rect::default(),
            search_text_overflow: Cell::new(0.0),
            #[cfg(test)]
            header_control_rects: Vec::new(),
            #[cfg(test)]
            sidebar_nav_rects: Vec::with_capacity(9),
            #[cfg(test)]
            net_stats_bottom_y: 0.0,
            #[cfg(test)]
            net_adapter_panel_y: 0.0,
            list_viewport: Rect::default(),
            list_content_h: 0.0,
            col_widths: [[None; 8]; 5],
            col_dividers: Vec::with_capacity(24),
            drawer_edge_x: None,
            drawer_panel_rect: Rect::default(),
            resize_drag: None,
            drawer_viewport: Rect::default(),
            drawer_content_h: 0.0,
            drawer_scroll_offset: 0.0,
            drawer_scroll_target: 0.0,
            scrollbar_thumb: Rect::default(),
            scrollbar_dragging: false,
            scrollbar_drag_offset: 0.0,
            context_menu: ContextMenuState::default(),
            context_menu_scroll: 0.0,
            window_focused: true,
            active_ime_pos: Cell::new(None),
            history_hover_idx: None,
            drawer_open: false,
            drawer_progress: 0.0,
            dock_progress: 0.0,
            modal_progress: 0.0,
            palette_progress: 0.0,
            menu_progress: 0.0,
            toast_alpha: 0.0,
            toast_hold_ticks: 0,
            nav_indicator_y: None,
            dtab_indicator_x: 0.0,
            hunter_seg_x: 0.0,
            cpu_seg_x: 0.0,
            mem_seg_x: 0.0,
            history_seg_x: 0.0,
            filter_underline_x: None,
            filter_underline_w: None,
            filter_underline_target: (0.0, 0.0),
            settings_anchor_x: None,
            settings_anchor_target: 0.0,
            anim_kpi_pct: [0.0; 4],
            kpi_pct_targets: [0.0; 4],
            anim_mem_comp: [0.0; 2],
            mem_comp_targets: [0.0; 2],
            switch_anim: [0.0; 24],
            switch_targets: [0.0; 24],
            switch_init: [false; 24],
            switch_counter: 0,
            tab_fade: 1.0,
            last_tick: None,
            caret_visible: true,
        })
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.painter.set_dpi(dpi);
    }

    pub fn set_active_tab(&mut self, tab: ActiveTab) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        self.page_generation = self.page_generation.wrapping_add(1);
        self.clear_text_focus();
        self.col_menu_open = false;
        self.release_inactive_tab_data();
        self.close_context_menu();
        self.hit_regions.clear();
        self.dbl_regions.clear();
        self.rclick_regions.clear();
    }

    pub fn clear_text_focus(&mut self) {
        self.search_focused = false;
        self.search_dragging = false;
        self.search_sel_anchor = None;
        self.run_input_focused = false;
        self.rule_input_focused = false;
        self.hunter_file_focused = false;
        self.hunter_port_focused = false;
        self.custom_accent_focused = false;
        self.text_selected_all = false;
    }

    fn release_inactive_tab_data(&mut self) {
        if self.active_tab != ActiveTab::Processes {
            self.cached_proc_items = Vec::new();
            self.proc_cache_key = None;
            self.selected_detail = None;
            self.selected_env = None;
            self.selected_trust = None;
            self.selected_threads = Vec::new();
            self.selected_handles = Vec::new();
            self.selected_modules = Vec::new();
        }
        if self.active_tab != ActiveTab::Services {
            self.services = Vec::new();
            self.service_name_keys = Vec::new();
            self.cached_svc_indices = Vec::new();
            self.svc_cache_key = None;
        }
        if self.active_tab != ActiveTab::Users {
            self.sessions = Vec::new();
            self.cached_users = Vec::new();
            self.user_cache_key = None;
        }
        if self.active_tab != ActiveTab::Startup {
            self.startups = Vec::new();
            self.startup_id_keys = Vec::new();
            self.startup_exes = Vec::new();
        }
        if self.active_tab != ActiveTab::Hunter {
            self.hunter_lockers = Vec::new();
            self.hunter_queried_path = None;
            self.hunter_selected_summary = None;
            self.hunter_error = None;
        }
        if self.active_tab != ActiveTab::Hunter || self.hunter_mode != HunterMode::Port {
            self.cached_ports = Vec::new();
            self.port_cache_key = None;
        }
        if self.active_tab != ActiveTab::Performance {
            if !self.history_points.is_empty() {
                self.history_points = Arc::from([]);
                self.history_cache_key = None;
                self.history_cpu = Vec::new();
                self.history_mem = Vec::new();
            }
            self.history_pinned_idx = None;
        }
    }

    pub fn set_history(&mut self, points: Arc<[HistoryPoint]>) {
        self.history_points = points;
        self.history_cache_key = None;
    }

    pub fn set_startups(&mut self, items: Vec<StartupItem>) {
        if self.context_menu.open
            && let Some(ContextAnchor::StartupId(id)) = &self.context_menu.anchor
            && !items.iter().any(|item| &item.id == id)
        {
            self.close_context_menu();
            self.show_toast("目标启动项已不存在，已取消菜单");
        }
        self.startup_exes = items
            .iter()
            .map(|item| extract_exe_from_cmd(&item.command))
            .collect();
        self.startup_enabled = items.iter().filter(|item| item.enabled).count();
        self.startup_id_keys = items
            .iter()
            .map(|item| Arc::from(item.id.as_str()))
            .collect();
        self.startups = items;
    }

    pub fn adjacent_process(&mut self, state: &AppState, previous: bool) -> Option<(usize, u32)> {
        self.prepare_process_items(state);
        let len = self.cached_proc_items.len();
        if len == 0 {
            return None;
        }
        let position = self
            .cached_proc_items
            .iter()
            .position(|item| {
                item.category_header.is_none() && Some(item.row.pid) == state.selected_pid
            })
            .unwrap_or(0);
        let mut next = if previous {
            position.saturating_sub(1)
        } else {
            (position + 1).min(len - 1)
        };
        if self
            .cached_proc_items
            .get(next)
            .is_some_and(|i| i.category_header.is_some())
        {
            if previous {
                while next > 0 && self.cached_proc_items[next].category_header.is_some() {
                    next -= 1;
                }
                if self.cached_proc_items[next].category_header.is_some() {
                    next = position;
                }
            } else {
                while next + 1 < len && self.cached_proc_items[next].category_header.is_some() {
                    next += 1;
                }
            }
        }
        let item = self.cached_proc_items.get(next)?;
        if item.category_header.is_some() {
            return None;
        }
        Some((next, item.row.pid))
    }

    pub fn first_process_pid(&mut self, state: &AppState) -> Option<u32> {
        self.cached_proc_items
            .iter()
            .find(|item| item.category_header.is_none())
            .map(|item| item.row.pid)
            .or_else(|| {
                state
                    .latest
                    .as_ref()
                    .and_then(|s| s.processes.first())
                    .map(|p| p.pid)
            })
    }

    pub fn set_services(&mut self, services: Vec<ServiceInfo>) {
        if self.context_menu.open
            && let Some(ContextAnchor::ServiceName(name)) = &self.context_menu.anchor
            && !services.iter().any(|svc| &svc.name == name)
        {
            self.close_context_menu();
            self.show_toast("目标服务已不存在，已取消菜单");
        }
        self.service_name_keys = services
            .iter()
            .map(|svc| Arc::from(svc.name.as_str()))
            .collect();
        self.services = services;
        self.svc_cache_key = None;
    }

    pub fn set_sessions(&mut self, sessions: Vec<UserSession>) {
        self.sessions = sessions;
        self.user_cache_key = None;
    }

    pub fn needs_ports(&self, state: &AppState) -> bool {
        match self.active_tab {
            ActiveTab::Hunter => self.hunter_mode == HunterMode::Port,
            ActiveTab::Processes => {
                state.mode == ViewMode::Pro || !state.search_query.trim().is_empty()
            }
            _ => false,
        }
    }

    fn prepare_process_items(&mut self, state: &AppState) {
        if self.active_tab != ActiveTab::Processes {
            return;
        }
        let same_view_params = self.proc_cache_key.as_ref().is_some_and(|k| {
            (k.1, k.2, k.3, k.4, k.5, k.6.as_str())
                == (
                    state.mode,
                    state.filter,
                    state.sort,
                    state.sort_asc,
                    state.tree_view,
                    state.search_query.as_str(),
                )
        });
        if same_view_params
            && self
                .proc_cache_key
                .as_ref()
                .is_some_and(|k| k.0 == state.view_rev)
        {
            return;
        }
        let stride = self.row_height() + 1.0;
        let top_idx = (self.scroll_target / stride).floor().max(0.0) as usize;
        let anchor = if same_view_params && self.scroll_target > 0.5 && !self.scrollbar_dragging {
            self.cached_proc_items.get(top_idx).map(|item| {
                if let Some(hdr) = item.category_header {
                    (Some(hdr.category), 0, 0, false)
                } else {
                    (
                        None,
                        item.row.pid,
                        item.row.create_time,
                        item.is_group_child,
                    )
                }
            })
        } else {
            None
        };
        let key = (
            state.view_rev,
            state.mode,
            state.filter,
            state.sort,
            state.sort_asc,
            state.tree_view,
            state.search_query.clone(),
        );
        let next_items = state.visible_process_items();
        if let Some((cat, pid, create_time, is_child)) = anchor
            && let Some(new_idx) = next_items.iter().position(|item| {
                if let Some(c) = cat {
                    item.category_header.is_some_and(|h| h.category == c)
                } else {
                    item.category_header.is_none()
                        && item.row.pid == pid
                        && item.row.create_time == create_time
                        && item.is_group_child == is_child
                }
            })
            && new_idx != top_idx
        {
            let max_scroll =
                (next_items.len() as f32 * stride + 8.0 - self.list_viewport.h).max(0.0);
            let delta = (new_idx as f32 - top_idx as f32) * stride;
            self.scroll_target = (self.scroll_target + delta).clamp(0.0, max_scroll);
            self.scroll_offset = (self.scroll_offset + delta).clamp(0.0, max_scroll);
        }
        self.cached_proc_items = next_items;
        self.selected_row_key = None;
        self.proc_cache_key = Some(key);
    }

    pub fn resize(&mut self, phys_w: u32, phys_h: u32, dpi: u32) {
        let scale = (dpi.max(96) as f32) / 96.0;
        self.width = (phys_w as f32 / scale).max(1.0);
        self.height = (phys_h as f32 / scale).max(1.0);
        self.painter.resize(phys_w, phys_h);
    }

    pub fn discard_resources(&mut self) {
        self.painter.discard_resources();
        self.fmt_buf.clear();
        self.fmt_buf.shrink_to(256);
        self.context_titles.clear();
        self.context_titles.shrink_to(2048);
        self.hit_regions.clear();
        self.dbl_regions.clear();
        self.rclick_regions.clear();
        self.text_input_rects.clear();
        self.cached_proc_items.clear();
        self.cached_proc_items.shrink_to_fit();
        self.proc_cache_key = None;
    }

    pub fn set_render_preference(&mut self, pref: RenderPreference) {
        self.painter.set_render_preference(pref);
    }

    pub fn row_height(&self) -> f32 {
        match self.row_density {
            0 => 28.0,
            2 => 40.0,
            _ => 34.0,
        }
    }

    pub fn set_accent_color(&mut self, accent: AccentColor) {
        self.accent_color = accent;
        self.theme = Theme::with_custom_accent(self.theme.mode, accent, self.custom_accent_hex);
    }

    pub fn set_custom_accent(&mut self, accent: AccentColor, custom_hex: Option<u32>) {
        self.accent_color = accent;
        self.custom_accent_hex = custom_hex;
        if let Some(hex) = custom_hex {
            self.custom_accent_input = format!("#{hex:06X}");
        }
        self.theme = Theme::with_custom_accent(self.theme.mode, accent, custom_hex);
    }

    pub fn set_font_scale_pct(&mut self, pct: u8) {
        let clamped = match pct {
            95 | 100 | 110 => pct,
            _ => 100,
        };
        self.font_scale_pct = clamped;
        self.painter.set_font_scale(clamped);
    }

    pub fn toggle_software_render(&mut self) {
        self.painter.toggle_software();
    }

    pub fn show_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some(msg.into());
        self.toast_alpha = 1.0;
        self.toast_hold_ticks = 110;
    }

    pub fn clear_toast(&mut self) {
        self.status_toast = None;
        self.toast_alpha = 0.0;
        self.toast_hold_ticks = 0;
    }

    pub fn is_context_menu_open(&self) -> bool {
        self.context_menu.open
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu.open = false;
        self.context_menu.anchor = None;
        self.context_menu_scroll = 0.0;
    }

    pub fn context_process_pid(&self) -> Option<u32> {
        if !self.context_menu.open {
            return None;
        }
        match self.context_menu.anchor {
            Some(ContextAnchor::ProcessPid(pid)) => Some(pid),
            _ => None,
        }
    }

    fn is_context_pid(&self, pid: u32) -> bool {
        self.context_menu.open && self.context_menu.anchor == Some(ContextAnchor::ProcessPid(pid))
    }

    fn is_context_service(&self, name: &str) -> bool {
        self.context_menu.open
            && matches!(&self.context_menu.anchor, Some(ContextAnchor::ServiceName(n)) if n == name)
    }

    fn is_context_startup(&self, id: &str) -> bool {
        self.context_menu.open
            && matches!(&self.context_menu.anchor, Some(ContextAnchor::StartupId(s)) if s == id)
    }

    fn is_context_session(&self, sid: u32) -> bool {
        self.context_menu.open && self.context_menu.anchor == Some(ContextAnchor::UserSession(sid))
    }

    fn is_context_hunter_port(&self, port: &ListeningPort) -> bool {
        self.context_menu.open
            && matches!(&self.context_menu.anchor, Some(ContextAnchor::HunterPort(key)) if key.matches(port))
    }

    fn draw_row_accent(&self, rr: Rect) {
        self.painter
            .fill_rounded_rect(rr, 6.0, self.theme.accent_soft);
    }

    pub fn reset_scroll(&mut self) {
        self.scroll_offset = 0.0;
        self.scroll_target = 0.0;
    }

    pub fn set_settings_category(&mut self, idx: usize) {
        self.settings_category = idx.min(5);
        self.reset_scroll();
    }

    pub fn scroll_to_pid(&mut self, state: &AppState, pid: u32) {
        let items = state.visible_process_items();
        if let Some(idx) = items.iter().position(|item| item.row.pid == pid) {
            let stride = self.row_height() + 1.0;
            let view_h = self.list_viewport.h.max(200.0);
            let y = (idx as f32 * stride - view_h * 0.35).max(0.0);
            self.scroll_offset = y;
            self.scroll_target = y;
        }
    }

    pub fn reset_drawer_scroll(&mut self) {
        self.drawer_scroll_offset = 0.0;
        self.drawer_scroll_target = 0.0;
    }

    pub fn trigger_tab_fade(&mut self) {
        self.tab_fade = 0.25;
    }

    pub fn is_text_input_at(&self, x: f32, y: f32) -> bool {
        self.text_input_rects.iter().any(|r| r.contains(x, y))
    }

    pub fn has_focused_text_input(&self) -> bool {
        self.palette_open
            || (self.run_modal_open && self.run_input_focused)
            || self.search_focused
            || self.rule_input_focused
            || self.hunter_file_focused
            || self.hunter_port_focused
            || self.custom_accent_focused
    }

    pub fn has_text_focus(&self) -> bool {
        self.window_focused && self.has_focused_text_input()
    }

    pub fn reset_caret(&mut self) {
        self.caret_visible = true;
    }

    pub fn toggle_caret(&mut self) -> bool {
        if self.has_text_focus() {
            self.caret_visible = !self.caret_visible;
            true
        } else {
            self.caret_visible = false;
            false
        }
    }

    pub fn any_overlay_open(&self) -> bool {
        self.run_modal_open
            || self.palette_open
            || self.context_menu.open
            || self.wait_chain_modal.is_some()
            || self.close_modal_open
    }

    pub fn open_close_modal(&mut self) {
        self.context_menu.open = false;
        self.col_menu_open = false;
        self.clear_text_focus();
        self.close_modal_open = true;
        self.close_modal_remember = false;
    }

    pub fn dismiss_close_modal(&mut self) {
        self.close_modal_open = false;
        self.close_modal_remember = false;
    }

    pub fn toggle_close_modal_remember(&mut self) {
        self.close_modal_remember = !self.close_modal_remember;
    }

    fn clamp_list_scroll(&mut self, viewport_h: f32, content_h: f32) {
        let max_scroll = (content_h - viewport_h).max(0.0);
        self.scroll_offset = self.scroll_offset.clamp(0.0, max_scroll);
        self.scroll_target = self.scroll_target.clamp(0.0, max_scroll);
    }

    fn clamp_drawer_scroll(&mut self, viewport_h: f32, content_h: f32) {
        let max_scroll = (content_h - viewport_h).max(0.0);
        self.drawer_scroll_offset = self.drawer_scroll_offset.clamp(0.0, max_scroll);
        self.drawer_scroll_target = self.drawer_scroll_target.clamp(0.0, max_scroll);
    }

    fn clip_regions_since(
        &mut self,
        hit_start: usize,
        dbl_start: usize,
        rclick_start: usize,
        clip: Rect,
    ) {
        let mut i = hit_start;
        while i < self.hit_regions.len() {
            if let Some(clipped) = self.hit_regions[i].rect.intersect(clip) {
                self.hit_regions[i].rect = clipped;
                i += 1;
            } else {
                self.hit_regions.remove(i);
            }
        }
        let mut i = dbl_start;
        while i < self.dbl_regions.len() {
            if let Some(clipped) = self.dbl_regions[i].rect.intersect(clip) {
                self.dbl_regions[i].rect = clipped;
                i += 1;
            } else {
                self.dbl_regions.remove(i);
            }
        }
        let mut i = rclick_start;
        while i < self.rclick_regions.len() {
            if let Some(clipped) = self.rclick_regions[i].rect.intersect(clip) {
                self.rclick_regions[i].rect = clipped;
                i += 1;
            } else {
                self.rclick_regions.remove(i);
            }
        }
    }

    pub fn search_selection_range(&self, text_len: usize) -> Option<(usize, usize)> {
        if self.text_selected_all && text_len > 0 {
            return Some((0, text_len));
        }
        let anchor = self.search_sel_anchor?.min(text_len);
        let caret = self.search_caret.min(text_len);
        if anchor != caret {
            Some((anchor.min(caret), anchor.max(caret)))
        } else {
            None
        }
    }

    pub fn sync_search_caret_bounds(&mut self, text: &str) {
        let clamp_boundary = |idx: usize| -> usize {
            let mut i = idx.min(text.len());
            while i > 0 && !text.is_char_boundary(i) {
                i -= 1;
            }
            i
        };
        self.search_caret = clamp_boundary(self.search_caret);
        if let Some(a) = self.search_sel_anchor {
            self.search_sel_anchor = Some(clamp_boundary(a));
        }
    }

    pub fn select_all_search(&mut self, text: &str) {
        self.search_focused = true;
        self.search_caret = text.len();
        if text.is_empty() {
            self.search_sel_anchor = None;
            self.text_selected_all = false;
        } else {
            self.search_sel_anchor = Some(0);
            self.text_selected_all = true;
        }
    }

    pub fn search_hit_test_x(&self, text: &str, x: f32) -> usize {
        if text.is_empty() || self.search_text_rect.w <= 0.0 {
            return 0;
        }
        let rel_x = (x - (self.search_text_rect.x - self.search_text_overflow.get())).max(0.0);
        self.painter
            .hit_test_text_offset(text, FontStyle::Small, rel_x)
    }

    pub fn start_search_drag(&mut self, text: &str, x: f32, y: f32) -> bool {
        if self.any_overlay_open() || self.col_menu_open || self.search_text_rect.w <= 0.0 {
            return false;
        }
        let hit_r = Rect::new(
            self.search_rect.x,
            self.search_rect.y,
            (self.search_text_rect.x + self.search_text_rect.w - self.search_rect.x).max(0.0),
            self.search_rect.h,
        );
        if !hit_r.contains(x, y) {
            return false;
        }
        let pos = self.search_hit_test_x(text, x);
        self.clear_text_focus();
        self.search_focused = true;
        self.search_caret = pos;
        self.search_sel_anchor = Some(pos);
        self.search_dragging = true;
        true
    }

    pub fn update_search_drag(&mut self, text: &str, x: f32) -> bool {
        if !self.search_dragging {
            return false;
        }
        let pos = self.search_hit_test_x(text, x);
        if pos != self.search_caret {
            self.search_caret = pos;
            self.text_selected_all = false;
            true
        } else {
            false
        }
    }

    pub fn stop_search_drag(&mut self) {
        if self.search_dragging {
            self.search_dragging = false;
            if self.search_sel_anchor == Some(self.search_caret) {
                self.search_sel_anchor = None;
            }
        }
    }

    fn draw_text_with_caret(
        &self,
        text: &str,
        placeholder: &str,
        rect: Rect,
        style: FontStyle,
        focused: bool,
        alpha: f32,
    ) {
        self.draw_text_with_caret_sel(text, placeholder, rect, style, focused, alpha, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_with_caret_sel(
        &self,
        text: &str,
        placeholder: &str,
        rect: Rect,
        style: FontStyle,
        focused: bool,
        alpha: f32,
        search_state: Option<(usize, Option<(usize, usize)>)>,
    ) {
        let t = self.theme;
        self.painter.push_clip(rect);
        let mut overflow = 0.0_f32;
        let caret_pos = search_state.map_or(text.len(), |(c, _)| c.min(text.len()));
        let sel_range = search_state.map(|(_, s)| s).unwrap_or_else(|| {
            (focused && self.text_selected_all && !text.is_empty()).then_some((0, text.len()))
        });

        if text.is_empty() {
            if !focused {
                self.painter.draw_text(
                    placeholder,
                    rect,
                    style,
                    TextAlign::Left,
                    fade_color(t.text_3, alpha),
                );
            }
        } else {
            let text_w = self.painter.measure_text_width(text, style);
            let caret_w = if caret_pos == text.len() {
                text_w
            } else {
                self.painter.measure_text_width(&text[..caret_pos], style)
            };
            let max_overflow = (text_w - (rect.w - 3.0)).max(0.0);
            if search_state.is_some() {
                let prev = self.search_text_overflow.get().clamp(0.0, max_overflow);
                overflow = if caret_w - prev > (rect.w - 4.0).max(0.0) {
                    (caret_w - (rect.w - 4.0).max(0.0)).min(max_overflow)
                } else if caret_w < prev {
                    caret_w.max(0.0)
                } else {
                    prev
                };
            } else {
                overflow = max_overflow;
            }
            let text_rect = Rect::new(rect.x - overflow, rect.y, text_w + 8.0, rect.h);
            if let Some((s0, s1)) = sel_range
                && s1 > s0
            {
                let x0 = self.painter.measure_text_width(&text[..s0], style);
                let x1 = if s1 == text.len() {
                    text_w
                } else {
                    self.painter.measure_text_width(&text[..s1], style)
                };
                let sel_h = match style {
                    FontStyle::Small | FontStyle::SmallMono => 16.0,
                    _ => 18.0,
                };
                let sel_y = (rect.y + (rect.h - sel_h) * 0.5).round();
                let sel_a = if t.mode == ThemeMode::Dark {
                    0.34
                } else {
                    0.22
                };
                self.painter.fill_rounded_rect(
                    Rect::new(
                        (rect.x - overflow + x0).round(),
                        sel_y,
                        (x1 - x0).ceil().max(4.0),
                        sel_h,
                    ),
                    3.0,
                    fade_color(t.accent, sel_a * alpha),
                );
            }
            self.painter.draw_text(
                text,
                text_rect,
                style,
                TextAlign::Left,
                fade_color(t.text_1, alpha),
            );
        }
        if search_state.is_some() {
            self.search_text_overflow.set(overflow);
        }
        if focused {
            let caret_w = if text.is_empty() || caret_pos == 0 {
                0.0
            } else {
                self.painter.measure_text_width(&text[..caret_pos], style)
            };
            let caret_x = (rect.x - overflow + caret_w)
                .clamp(rect.x, (rect.x + rect.w - 2.0).max(rect.x))
                .round()
                + 0.25;
            let caret_h = match style {
                FontStyle::Small | FontStyle::SmallMono => 14.0,
                _ => 16.0,
            };
            let caret_y = (rect.y + (rect.h - caret_h) * 0.5).round();
            self.active_ime_pos
                .set(Some((caret_x, caret_y + caret_h + 2.0)));
            let has_nonempty_sel = sel_range.is_some_and(|(s0, s1)| s1 > s0);
            if self.window_focused && self.caret_visible && !has_nonempty_sel {
                self.painter.fill_rect(
                    Rect::new(caret_x, caret_y, 1.5, caret_h),
                    fade_color(t.ink, alpha),
                );
            }
        }
        self.painter.pop_clip();
    }

    pub fn take_pending_icons(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_icons)
    }

    pub fn accept_icon(&mut self, path: &str, pixels: Option<velt_core::IconPixels>) {
        self.icon_key.clear();
        self.icon_key
            .extend(path.chars().flat_map(char::to_lowercase));
        self.pending_icon_set.remove(&self.icon_key);
        self.icon_cache.insert(path, pixels);
    }

    pub fn ime_position(&self) -> Option<(f32, f32)> {
        if let Some(pos) = self.active_ime_pos.get() {
            return Some(pos);
        }
        if self.search_focused && self.search_rect.w > 0.0 {
            Some((
                self.search_rect.x + 12.0,
                self.search_rect.y + self.search_rect.h + 4.0,
            ))
        } else {
            None
        }
    }

    pub fn update_hover(&mut self, x: f32, y: f32) -> bool {
        let old_pos = self.hover_pos;
        self.hover_pos = (x, y);
        if self.drag_scrollbar(y) {
            return true;
        }
        let action = self.hit_test(x, y);
        let row_idx = if self.any_overlay_open() {
            None
        } else {
            self.rclick_regions
                .iter()
                .rposition(|region| region.rect.contains(x, y))
                .map(|i| i as isize)
        };
        let history_idx = if self.active_tab == ActiveTab::Performance
            && self.active_metric == PerfMetric::History
            && !self.any_overlay_open()
            && self.history_plot.contains(x, y)
        {
            let count = self.history_points.len().saturating_sub(self.history_start);
            (count > 0).then(|| {
                (((x - self.history_plot.x) / self.history_plot.w.max(1.0)).clamp(0.0, 1.0)
                    * count.saturating_sub(1) as f32)
                    .round() as usize
            })
        } else {
            None
        };
        let changed = action != self.last_hover_action
            || row_idx != self.last_hover_row
            || history_idx != self.history_hover_idx
            || self.scrollbar_thumb.contains(x, y)
                != self.scrollbar_thumb.contains(old_pos.0, old_pos.1);
        self.history_hover_idx = history_idx;
        self.last_hover_action = action;
        self.last_hover_row = row_idx;
        changed
    }

    pub fn scroll(&mut self, wheel_steps: f32, total_rows: usize) -> bool {
        let content_h = self
            .list_content_h
            .max((total_rows as f32) * (self.row_height() + 1.0));
        let max_scroll = (content_h - self.list_viewport.h).max(0.0);
        let prev = self.scroll_target;
        let next = (self.scroll_target - wheel_steps * 84.0).clamp(0.0, max_scroll);
        self.scroll_target = if next <= 0.01 { 0.0 } else { next };
        (self.scroll_target - prev).abs() > 0.01
            || (self.scroll_offset - self.scroll_target).abs() > 0.01
    }

    pub fn scroll_at(&mut self, x: f32, y: f32, wheel_steps: f32, total_rows: usize) -> bool {
        if self.context_menu.open {
            let max_h = (self.height - 16.0).max(120.0);
            let sep_count = self
                .context_menu
                .items
                .iter()
                .filter(|i| i.separator_before)
                .count();
            let header_h = if !self.context_menu.title.is_empty() {
                28.0
            } else {
                0.0
            };
            let full_h = 12.0
                + header_h
                + self.context_menu.items.len() as f32 * MENU_ITEM_H
                + sep_count as f32 * 7.0;
            if full_h > max_h {
                let prev = self.context_menu_scroll;
                self.context_menu_scroll =
                    (self.context_menu_scroll - wheel_steps * 42.0).clamp(0.0, full_h - max_h);
                return (self.context_menu_scroll - prev).abs() > 0.1;
            }
            return false;
        }
        if self.any_overlay_open() || self.col_menu_open {
            return false;
        }
        if self.drawer_panel_rect.w > 0.0 && self.drawer_panel_rect.contains(x, y) {
            if self.drawer_viewport.w > 0.0 {
                let max_scroll = (self.drawer_content_h - self.drawer_viewport.h).max(0.0);
                let prev = self.drawer_scroll_target;
                let next = (self.drawer_scroll_target - wheel_steps * 72.0).clamp(0.0, max_scroll);
                self.drawer_scroll_target = if next <= 0.01 { 0.0 } else { next };
                return (self.drawer_scroll_target - prev).abs() > 0.01
                    || (self.drawer_scroll_offset - self.drawer_scroll_target).abs() > 0.01;
            }
            return false;
        }
        if self.list_viewport.w > 0.0 && self.list_viewport.contains(x, y) {
            return self.scroll(wheel_steps, total_rows);
        }
        false
    }

    pub fn scroll_by_page(&mut self, pages: f32, total_rows: usize) -> bool {
        let content_h = self
            .list_content_h
            .max((total_rows as f32) * (self.row_height() + 1.0));
        let max_scroll = (content_h - self.list_viewport.h).max(0.0);
        let step = (self.list_viewport.h * 0.85).max(self.row_height() * 4.0);
        let prev = self.scroll_offset;
        self.scroll_offset = (self.scroll_offset + pages * step).clamp(0.0, max_scroll);
        self.scroll_target = self.scroll_offset;
        (self.scroll_offset - prev).abs() > 0.01
    }

    pub fn scroll_to_edge(&mut self, bottom: bool, total_rows: usize) -> bool {
        let content_h = self
            .list_content_h
            .max((total_rows as f32) * (self.row_height() + 1.0));
        let max_scroll = (content_h - self.list_viewport.h).max(0.0);
        let prev = self.scroll_offset;
        self.scroll_offset = if bottom { max_scroll } else { 0.0 };
        self.scroll_target = self.scroll_offset;
        (self.scroll_offset - prev).abs() > 0.01
    }

    pub fn is_resize_hover(&self, x: f32, y: f32) -> bool {
        if self.resize_drag.is_some() {
            return true;
        }
        if self.any_overlay_open() {
            return false;
        }
        if let Some((ex, y0, y1)) = self.drawer_edge_x
            && (x - ex).abs() <= 4.5
            && y >= y0
            && y <= y1
        {
            return true;
        }
        self.col_dividers
            .iter()
            .any(|d| (x - d.x).abs() <= 6.0 && y >= d.y0 && y <= d.y1)
    }

    pub fn start_resize_drag(&mut self, x: f32, y: f32) -> bool {
        if self.any_overlay_open() {
            return false;
        }
        if let Some((ex, y0, y1)) = self.drawer_edge_x
            && (x - ex).abs() <= 4.5
            && y >= y0
            && y <= y1
        {
            self.resize_drag = Some(ResizeDrag::Drawer {
                start_x: x,
                start_w: self.drawer_width,
            });
            return true;
        }
        if let Some(d) = self
            .col_dividers
            .iter()
            .find(|d| (x - d.x).abs() <= 6.0 && y >= d.y0 && y <= d.y1)
            .copied()
        {
            let left = d.left.map(|s| ColSideDrag {
                col_idx: s.col_idx,
                start_w: self.col_widths[d.table_id as usize][s.col_idx].unwrap_or(s.default_w),
                min_w: s.min_w,
                max_w: s.max_w,
            });
            let right = d.right.map(|s| ColSideDrag {
                col_idx: s.col_idx,
                start_w: self.col_widths[d.table_id as usize][s.col_idx].unwrap_or(s.default_w),
                min_w: s.min_w,
                max_w: s.max_w,
            });
            self.resize_drag = Some(ResizeDrag::Column {
                table_id: d.table_id,
                start_x: x,
                left,
                right,
            });
            return true;
        }
        false
    }

    pub fn update_resize_drag(&mut self, x: f32) -> bool {
        let Some(drag) = self.resize_drag else {
            return false;
        };
        match drag {
            ResizeDrag::Drawer { start_x, start_w } => {
                let next = (start_w + (start_x - x)).clamp(300.0, 560.0).round();
                if (next - self.drawer_width).abs() >= 1.0 {
                    self.drawer_width = next;
                    return true;
                }
            }
            ResizeDrag::Column {
                table_id,
                start_x,
                left,
                right,
            } => {
                let dx = x - start_x;
                match (left, right) {
                    (Some(l), Some(r)) => {
                        let min_dx = (l.min_w - l.start_w).max(r.start_w - r.max_w);
                        let max_dx = (l.max_w - l.start_w).min(r.start_w - r.min_w);
                        let applied =
                            safe_clamp(safe_clamp(dx, min_dx, max_dx).round(), min_dx, max_dx);
                        let next_l = l.start_w + applied;
                        let next_r = r.start_w - applied;
                        let row = &mut self.col_widths[table_id as usize];
                        if row[l.col_idx].unwrap_or(l.start_w) != next_l
                            || row[r.col_idx].unwrap_or(r.start_w) != next_r
                        {
                            row[l.col_idx] = Some(next_l);
                            row[r.col_idx] = Some(next_r);
                            return true;
                        }
                    }
                    (Some(l), None) => {
                        let next_l = safe_clamp(l.start_w + dx, l.min_w, l.max_w).round();
                        let slot = &mut self.col_widths[table_id as usize][l.col_idx];
                        if slot.unwrap_or(l.start_w) != next_l {
                            *slot = Some(next_l);
                            return true;
                        }
                    }
                    (None, Some(r)) => {
                        let next_r = safe_clamp(r.start_w - dx, r.min_w, r.max_w).round();
                        let slot = &mut self.col_widths[table_id as usize][r.col_idx];
                        if slot.unwrap_or(r.start_w) != next_r {
                            *slot = Some(next_r);
                            return true;
                        }
                    }
                    (None, None) => {}
                }
            }
        }
        false
    }

    pub fn stop_resize_drag(&mut self) {
        self.resize_drag = None;
    }

    pub fn reset_divider_at(&mut self, x: f32, y: f32) -> bool {
        if self.any_overlay_open() {
            return false;
        }
        if let Some(d) = self
            .col_dividers
            .iter()
            .find(|d| (x - d.x).abs() <= 6.0 && y >= d.y0 && y <= d.y1)
            .copied()
        {
            if let Some(l) = d.left {
                self.col_widths[d.table_id as usize][l.col_idx] = None;
            }
            if let Some(r) = d.right {
                self.col_widths[d.table_id as usize][r.col_idx] = None;
            }
            return true;
        }
        false
    }

    fn col_w(&self, table_id: u8, col_idx: usize, default_w: f32) -> f32 {
        self.col_widths[table_id as usize][col_idx].unwrap_or(default_w)
    }

    fn draw_static_col_divider(&self, x: f32, hdr: Rect) {
        self.draw_col_divider_line(x, hdr, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_sortable_col_header(
        &mut self,
        state: &AppState,
        col: SortColumn,
        label: &str,
        rect: Rect,
        style: FontStyle,
        align: TextAlign,
        inset_left: bool,
        inset_right: bool,
    ) {
        let t = self.theme;
        let active = state.sort == col;
        let hit_x = rect.x + if inset_left { 6.0 } else { 0.0 };
        let hit_r_edge = rect.x + rect.w - if inset_right { 6.0 } else { 0.0 };
        let hit_rect = Rect::new(hit_x, rect.y, (hit_r_edge - hit_x).max(4.0), rect.h);
        let hovered = !self.any_overlay_open()
            && !self.col_menu_open
            && !self.is_resize_hover(self.hover_pos.0, self.hover_pos.1)
            && hit_rect.contains(self.hover_pos.0, self.hover_pos.1);

        if hovered && !active {
            self.painter.fill_rounded_rect(
                Rect::new(
                    hit_rect.x + 2.0,
                    rect.y + 2.0,
                    (hit_rect.w - 4.0).max(4.0),
                    (rect.h - 4.0).max(4.0),
                ),
                5.0,
                t.hover,
            );
        }

        let text_color = if active {
            t.text_1
        } else if hovered {
            t.text_2
        } else {
            t.text_3
        };
        let text_rect = if align == TextAlign::Left {
            Rect::new(rect.x + 12.0, rect.y, (rect.w - 12.0).max(20.0), rect.h)
        } else {
            rect
        };

        if active {
            let arrow = if state.sort_asc { "▴" } else { "▾" };
            let mut fmt_buf = std::mem::take(&mut self.fmt_buf);
            let text = format_text(&mut fmt_buf, format_args!("{label} {arrow}"));
            self.painter
                .draw_text(text, text_rect, style, align, text_color);
            self.fmt_buf = fmt_buf;
            let bar_w = (hit_rect.w - 12.0).clamp(14.0, 28.0);
            let bar_x = match align {
                TextAlign::Left => rect.x + 12.0,
                _ => (rect.x + (rect.w - bar_w) * 0.5).round(),
            };
            self.painter.fill_rect(
                Rect::new(bar_x, rect.y + rect.h - 2.0, bar_w, 1.5),
                t.accent,
            );
        } else {
            self.painter
                .draw_text(label, text_rect, style, align, text_color);
        }

        self.hit_regions.push(HitRegion {
            rect: hit_rect,
            action: UiAction::SortBy(col),
        });
    }

    fn draw_col_divider_line(&self, x: f32, hdr: Rect, highlight: bool) {
        let t = self.theme;
        let line_x = x.round() + 0.5;
        let y0 = (hdr.y + 6.0).round();
        let y1 = (hdr.y + hdr.h - 6.0).round();
        self.painter.draw_line(
            line_x,
            y0,
            line_x,
            y1,
            1.0,
            if highlight { t.ink } else { t.border },
        );
    }

    fn push_col_divider(
        &mut self,
        x: f32,
        hdr: Rect,
        table_id: u8,
        left: Option<ColSide>,
        right: Option<ColSide>,
    ) {
        let is_dragging = matches!(
            self.resize_drag,
            Some(ResizeDrag::Column {
                table_id: tid,
                left: dl,
                right: dr,
                ..
            }) if tid == table_id
                && dl.map(|s| s.col_idx) == left.map(|s| s.col_idx)
                && dr.map(|s| s.col_idx) == right.map(|s| s.col_idx)
        );
        let is_hovered = !self.any_overlay_open()
            && !self.col_menu_open
            && self.resize_drag.is_none()
            && (self.hover_pos.0 - x).abs() <= 6.0
            && self.hover_pos.1 >= hdr.y
            && self.hover_pos.1 <= hdr.y + hdr.h;
        self.draw_col_divider_line(x, hdr, is_dragging || is_hovered);
        self.col_dividers.push(ColDivider {
            x,
            y0: hdr.y,
            y1: hdr.y + hdr.h,
            table_id,
            left,
            right,
        });
    }

    pub fn ensure_row_visible(&mut self, row_index: usize) {
        if self.list_viewport.h <= 0.0 {
            return;
        }
        let stride = self.row_height() + 1.0;
        let top = row_index as f32 * stride;
        let bottom = top + self.row_height() + 4.0;
        if top < self.scroll_target {
            self.scroll_target = top;
        } else if bottom > self.scroll_target + self.list_viewport.h {
            self.scroll_target = (bottom - self.list_viewport.h).max(0.0);
        }
    }

    pub fn start_scrollbar_drag(&mut self, x: f32, y: f32) -> bool {
        if self.any_overlay_open() || self.col_menu_open {
            return false;
        }
        if self.scrollbar_thumb.w > 0.0 && self.scrollbar_thumb.contains(x, y) {
            self.scrollbar_dragging = true;
            self.scrollbar_drag_offset = y - self.scrollbar_thumb.y;
            return true;
        }
        false
    }

    pub fn drag_scrollbar(&mut self, y: f32) -> bool {
        if !self.scrollbar_dragging {
            return false;
        }
        let max_scroll = (self.list_content_h - self.list_viewport.h).max(0.0);
        let track_h = (self.list_viewport.h - self.scrollbar_thumb.h).max(1.0);
        let rel = ((y - self.scrollbar_drag_offset) - self.list_viewport.y).clamp(0.0, track_h);
        let ratio = rel / track_h;
        let changed = self.scroll_offset != ratio * max_scroll;
        self.scroll_target = ratio * max_scroll;
        self.scroll_offset = self.scroll_target;
        changed
    }

    pub fn stop_scrollbar_drag(&mut self) {
        self.scrollbar_dragging = false;
    }

    pub fn tick_animations(&mut self, state: &AppState) -> (bool, bool) {
        let before_a = (
            self.drawer_progress,
            self.dock_progress,
            self.modal_progress,
            self.palette_progress,
            self.menu_progress,
            self.nav_indicator_y,
            self.dtab_indicator_x,
            self.hunter_seg_x,
            self.cpu_seg_x,
            self.mem_seg_x,
            self.history_seg_x,
        );
        let before_b = (
            self.filter_underline_x,
            self.filter_underline_w,
            self.settings_anchor_x,
            self.anim_kpi_pct,
            self.anim_mem_comp,
            self.tab_fade,
            self.scroll_offset,
            self.drawer_scroll_offset,
        );
        let switch_before = self.switch_anim;
        let toast_before = (self.toast_alpha, self.status_toast.is_some());
        let now = Instant::now();
        let dt = self
            .last_tick
            .map_or(1.0 / 60.0, |prev| now.duration_since(prev).as_secs_f32())
            .clamp(0.001, 0.05);
        self.last_tick = Some(now);

        let scroll_decay = 1.0 - (-38.0 * dt).exp();
        let fast_decay = 1.0 - (-26.0 * dt).exp();
        let mut active = false;

        let drawer_target = if self.active_tab == ActiveTab::Processes && self.drawer_open {
            1.0
        } else {
            0.0
        };
        active |= step_toward(&mut self.drawer_progress, drawer_target, fast_decay);

        let dock_target = if self.active_tab == ActiveTab::Processes && state.selected_pid.is_some()
        {
            1.0
        } else {
            0.0
        };
        active |= step_toward(&mut self.dock_progress, dock_target, fast_decay);

        let modal_target = if self.run_modal_open { 1.0 } else { 0.0 };
        active |= step_toward(&mut self.modal_progress, modal_target, fast_decay);

        let palette_target = if self.palette_open { 1.0 } else { 0.0 };
        active |= step_toward(&mut self.palette_progress, palette_target, fast_decay);

        let menu_target = if self.context_menu.open { 1.0 } else { 0.0 };
        active |= step_toward(&mut self.menu_progress, menu_target, fast_decay);

        let nav_target = self.target_nav_indicator_y();
        if let Some(ref mut y) = self.nav_indicator_y {
            active |= step_toward(y, nav_target, fast_decay);
        }

        if let Some(ref mut fx) = self.filter_underline_x {
            active |= step_toward_px(fx, self.filter_underline_target.0, fast_decay);
        }
        if let Some(ref mut fw) = self.filter_underline_w {
            active |= step_toward_px(fw, self.filter_underline_target.1, fast_decay);
        }
        if let Some(ref mut ax) = self.settings_anchor_x {
            active |= step_toward_px(ax, self.settings_anchor_target, fast_decay);
        }

        for i in 0..4 {
            active |= step_toward_px(
                &mut self.anim_kpi_pct[i],
                self.kpi_pct_targets[i],
                fast_decay,
            );
        }
        for i in 0..2 {
            active |= step_toward(
                &mut self.anim_mem_comp[i],
                self.mem_comp_targets[i],
                fast_decay,
            );
        }
        for i in 0..self.switch_anim.len() {
            if self.switch_init[i] {
                active |= step_toward(&mut self.switch_anim[i], self.switch_targets[i], fast_decay);
            }
        }

        let dtab_target = match state.drawer_tab {
            DrawerTab::Overview => 0.0,
            DrawerTab::Modules => 1.0,
            DrawerTab::ThreadsHandles => 2.0,
        };
        active |= step_toward(&mut self.dtab_indicator_x, dtab_target, fast_decay);

        let hunter_seg_target = if self.hunter_mode == HunterMode::Port {
            1.0
        } else {
            0.0
        };
        active |= step_toward(&mut self.hunter_seg_x, hunter_seg_target, fast_decay);

        let cpu_seg_target = if self.cpu_grid_mode { 1.0 } else { 0.0 };
        active |= step_toward(&mut self.cpu_seg_x, cpu_seg_target, fast_decay);

        let mem_seg_target = if self.mem_clean_deep { 1.0 } else { 0.0 };
        active |= step_toward(&mut self.mem_seg_x, mem_seg_target, fast_decay);

        let hist_seg_target = if self.history_window_7d { 1.0 } else { 0.0 };
        active |= step_toward(&mut self.history_seg_x, hist_seg_target, fast_decay);

        active |= step_toward(&mut self.tab_fade, 1.0, fast_decay);

        let snap_eps = 0.5 / ((self.painter.dpi().max(96) as f32) / 96.0);
        if (self.scroll_offset - self.scroll_target).abs() > snap_eps {
            self.scroll_offset += (self.scroll_target - self.scroll_offset) * scroll_decay;
            if (self.scroll_offset - self.scroll_target).abs() <= snap_eps {
                self.scroll_offset = self.scroll_target;
            } else {
                active = true;
            }
        } else {
            self.scroll_offset = self.scroll_target;
        }

        if (self.drawer_scroll_offset - self.drawer_scroll_target).abs() > snap_eps {
            self.drawer_scroll_offset +=
                (self.drawer_scroll_target - self.drawer_scroll_offset) * scroll_decay;
            if (self.drawer_scroll_offset - self.drawer_scroll_target).abs() <= snap_eps {
                self.drawer_scroll_offset = self.drawer_scroll_target;
            } else {
                active = true;
            }
        } else {
            self.drawer_scroll_offset = self.drawer_scroll_target;
        }

        if self.status_toast.is_some() {
            if self.toast_hold_ticks > 0 {
                self.toast_hold_ticks -= 1;
                active = true;
            } else if self.toast_alpha > 0.02 {
                self.toast_alpha = (self.toast_alpha - dt * 4.5).max(0.0);
                active = true;
            } else {
                self.status_toast = None;
                self.toast_alpha = 0.0;
            }
        }

        if !active {
            self.last_tick = None;
        }

        let after_a = (
            self.drawer_progress,
            self.dock_progress,
            self.modal_progress,
            self.palette_progress,
            self.menu_progress,
            self.nav_indicator_y,
            self.dtab_indicator_x,
            self.hunter_seg_x,
            self.cpu_seg_x,
            self.mem_seg_x,
            self.history_seg_x,
        );
        let after_b = (
            self.filter_underline_x,
            self.filter_underline_w,
            self.settings_anchor_x,
            self.anim_kpi_pct,
            self.anim_mem_comp,
            self.tab_fade,
            self.scroll_offset,
            self.drawer_scroll_offset,
        );
        (
            active,
            before_a != after_a
                || before_b != after_b
                || switch_before != self.switch_anim
                || toast_before != (self.toast_alpha, self.status_toast.is_some()),
        )
    }

    fn target_nav_indicator_y(&self) -> f32 {
        let idx = self.active_tab.nav_index();
        if idx <= 4 {
            68.0 + idx as f32 * 35.0 + 7.5
        } else if idx == 5 {
            68.0 + 5.0 * 35.0 + 30.0 + 7.5
        } else if idx == 6 {
            68.0 + 5.0 * 35.0 + 30.0 + 35.0 + 7.5
        } else {
            (self.height - 68.0).round() + 0.5 + 8.0 + 7.5
        }
    }

    pub fn hit_test(&self, x: f32, y: f32) -> UiAction {
        for region in self.hit_regions.iter().rev() {
            if region.rect.contains(x, y) {
                return region.action.clone();
            }
        }
        UiAction::None
    }

    pub fn double_click_at(&self, x: f32, y: f32) -> Option<DoubleClickAction> {
        if self.any_overlay_open() || self.col_menu_open {
            return None;
        }
        for region in self.dbl_regions.iter().rev() {
            if region.rect.contains(x, y) {
                return Some(region.action.clone());
            }
        }
        None
    }

    pub fn open_context_menu_at(&mut self, x: f32, y: f32) -> bool {
        if self.run_modal_open
            || self.palette_open
            || self.wait_chain_modal.is_some()
            || self.col_menu_open
            || self.close_modal_open
        {
            return false;
        }
        let matched = self
            .rclick_regions
            .iter()
            .rev()
            .find(|r| r.rect.contains(x, y))
            .map(|r| {
                (
                    self.context_titles[r.title.clone()].to_owned(),
                    r.target.clone(),
                )
            });
        let Some((title, target)) = matched else {
            self.context_menu.open = false;
            self.context_menu.anchor = None;
            return false;
        };

        let anchor = match &target {
            ContextTarget::Process { pid, .. } => ContextAnchor::ProcessPid(*pid),
            ContextTarget::Service { name, .. } => ContextAnchor::ServiceName(name.to_string()),
            ContextTarget::Startup { id, .. } => ContextAnchor::StartupId(id.to_string()),
            ContextTarget::UserSession { session_id } => ContextAnchor::UserSession(*session_id),
            ContextTarget::HunterPort { key, .. } => ContextAnchor::HunterPort(key.clone()),
        };

        let items = match target {
            ContextTarget::Process {
                pid,
                has_children,
                is_expanded,
                is_suspended,
                has_exe,
                has_window,
            } => {
                let mut list = Vec::new();
                if has_children {
                    list.push(ContextMenuItem {
                        label: if is_expanded {
                            "折叠子进程"
                        } else {
                            "展开子进程"
                        },
                        hint: "Enter",
                        enabled: true,
                        danger: false,
                        separator_before: false,
                        action: UiAction::ToggleExpandPid(pid),
                    });
                }
                list.push(ContextMenuItem {
                    label: "查看专业详情",
                    hint: "双击",
                    enabled: true,
                    danger: false,
                    separator_before: false,
                    action: UiAction::OpenProInspectorPid(pid),
                });
                list.push(ContextMenuItem {
                    label: if is_suspended {
                        "恢复进程"
                    } else {
                        "挂起进程"
                    },
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: true,
                    action: UiAction::ToggleSuspendPid(pid),
                });
                list.push(ContextMenuItem {
                    label: "设为高优先级",
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: false,
                    action: UiAction::SetProcessPriorityPid(pid, PriorityClass::High),
                });
                list.push(ContextMenuItem {
                    label: "设为正常优先级",
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: false,
                    action: UiAction::SetProcessPriorityPid(pid, PriorityClass::Normal),
                });
                list.push(ContextMenuItem {
                    label: "设为低优先级",
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: false,
                    action: UiAction::SetProcessPriorityPid(pid, PriorityClass::Idle),
                });
                list.push(ContextMenuItem {
                    label: "效率模式 (EcoQoS)",
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: false,
                    action: UiAction::SetEfficiencyModePid(pid, true),
                });
                list.push(ContextMenuItem {
                    label: "内存瘦身 (清理工作集)",
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: false,
                    action: UiAction::EmptyWorkingSetPid(pid),
                });
                list.push(ContextMenuItem {
                    label: "创建转储 (.dmp)",
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: false,
                    action: UiAction::WriteMinidumpPid(pid),
                });
                list.push(ContextMenuItem {
                    label: "分析等待链",
                    hint: "",
                    enabled: pid > 4,
                    danger: false,
                    separator_before: false,
                    action: UiAction::AnalyzeWaitChainPid(pid),
                });
                if has_window && pid > 4 {
                    let is_topmost = velt_core::is_window_topmost(pid);
                    list.push(ContextMenuItem {
                        label: if is_topmost {
                            "取消置顶窗口"
                        } else {
                            "置顶窗口"
                        },
                        hint: "",
                        enabled: true,
                        danger: false,
                        separator_before: true,
                        action: UiAction::ToggleWindowTopmostPid(pid),
                    });
                    list.push(ContextMenuItem {
                        label: "拉回屏幕居中",
                        hint: "",
                        enabled: true,
                        danger: false,
                        separator_before: false,
                        action: UiAction::CenterWindowPid(pid),
                    });
                }
                list.push(ContextMenuItem {
                    label: "打开文件所在位置",
                    hint: "",
                    enabled: has_exe,
                    danger: false,
                    separator_before: true,
                    action: UiAction::OpenProcessLocationPid(pid),
                });
                list.push(ContextMenuItem {
                    label: "复制路径",
                    hint: "",
                    enabled: has_exe,
                    danger: false,
                    separator_before: false,
                    action: UiAction::CopyProcessPathPid(pid),
                });
                list.push(ContextMenuItem {
                    label: "复制 PID",
                    hint: "",
                    enabled: true,
                    danger: false,
                    separator_before: false,
                    action: UiAction::CopyProcessPid(pid),
                });
                list.push(ContextMenuItem {
                    label: "结束任务",
                    hint: "Del",
                    enabled: pid > 4,
                    danger: true,
                    separator_before: true,
                    action: UiAction::EndProcessPid(pid),
                });
                list.push(ContextMenuItem {
                    label: "结束进程树",
                    hint: "",
                    enabled: pid > 4,
                    danger: true,
                    separator_before: false,
                    action: UiAction::KillProcessTreePid(pid),
                });
                list
            }
            ContextTarget::Service { name, running } => {
                vec![
                    ContextMenuItem {
                        label: "启动服务",
                        hint: "",
                        enabled: !running,
                        danger: false,
                        separator_before: false,
                        action: UiAction::ToggleService(Arc::clone(&name)),
                    },
                    ContextMenuItem {
                        label: "停止服务",
                        hint: "",
                        enabled: running,
                        danger: true,
                        separator_before: false,
                        action: UiAction::ToggleService(Arc::clone(&name)),
                    },
                    ContextMenuItem {
                        label: "重启服务",
                        hint: "",
                        enabled: true,
                        danger: false,
                        separator_before: false,
                        action: UiAction::RestartService(Arc::clone(&name)),
                    },
                    ContextMenuItem {
                        label: "复制服务名",
                        hint: "",
                        enabled: true,
                        danger: false,
                        separator_before: true,
                        action: UiAction::CopyServiceName(name),
                    },
                ]
            }
            ContextTarget::Startup {
                id,
                enabled,
                has_cmd,
                can_delete,
            } => {
                let mut items = vec![
                    ContextMenuItem {
                        label: if enabled {
                            "禁用启动项"
                        } else {
                            "启用启动项"
                        },
                        hint: "",
                        enabled: true,
                        danger: false,
                        separator_before: false,
                        action: UiAction::ToggleStartup(Arc::clone(&id)),
                    },
                    ContextMenuItem {
                        label: "打开文件所在位置",
                        hint: "",
                        enabled: has_cmd,
                        danger: false,
                        separator_before: true,
                        action: UiAction::OpenStartupLocation(Arc::clone(&id)),
                    },
                    ContextMenuItem {
                        label: "复制命令",
                        hint: "",
                        enabled: has_cmd,
                        danger: false,
                        separator_before: false,
                        action: UiAction::CopyStartupCommand(Arc::clone(&id)),
                    },
                ];
                if can_delete {
                    items.push(ContextMenuItem {
                        label: "删除启动项",
                        hint: "",
                        enabled: true,
                        danger: true,
                        separator_before: true,
                        action: UiAction::DeleteStartupItem(id),
                    });
                }
                items
            }
            ContextTarget::UserSession { session_id } => vec![
                ContextMenuItem {
                    label: "断开会话",
                    hint: "",
                    enabled: true,
                    danger: false,
                    separator_before: false,
                    action: UiAction::DisconnectSession(session_id),
                },
                ContextMenuItem {
                    label: "注销会话",
                    hint: "",
                    enabled: true,
                    danger: true,
                    separator_before: false,
                    action: UiAction::LogoffSession(session_id),
                },
            ],
            ContextTarget::HunterPort { key, is_tcp } => {
                let pid = key.pid;
                let mut items = vec![
                    ContextMenuItem {
                        label: "查看专业详情",
                        hint: "双击",
                        enabled: pid > 0,
                        danger: false,
                        separator_before: false,
                        action: UiAction::OpenProInspectorPid(pid),
                    },
                    ContextMenuItem {
                        label: "定位到对应进程",
                        hint: "",
                        enabled: pid > 0,
                        danger: false,
                        separator_before: false,
                        action: UiAction::LocatePortPid(pid),
                    },
                    ContextMenuItem {
                        label: "复制本地地址",
                        hint: "",
                        enabled: true,
                        danger: false,
                        separator_before: false,
                        action: UiAction::CopyHunterPortAddress(key.clone()),
                    },
                ];
                if is_tcp {
                    items.push(ContextMenuItem {
                        label: "断开此 TCP 连接",
                        hint: "",
                        enabled: pid > 0,
                        danger: true,
                        separator_before: true,
                        action: UiAction::DisconnectHunterTcp(key),
                    });
                }
                items.push(ContextMenuItem {
                    label: "释放端口 (结束进程)",
                    hint: "",
                    enabled: pid > 4,
                    danger: true,
                    separator_before: !is_tcp,
                    action: UiAction::KillPortPid(pid),
                });
                items
            }
        };

        self.context_menu = ContextMenuState {
            open: true,
            x,
            y,
            title,
            anchor: Some(anchor),
            items,
        };
        self.menu_progress = 0.05;
        true
    }

    pub fn is_drag_region(&self, x: f32, y: f32) -> bool {
        if self.run_modal_open || self.context_menu.open {
            return false;
        }
        if !self.header_rect.contains(x, y) && !(x < SIDEBAR_W && y < HEADER_H) {
            return false;
        }
        self.hit_test(x, y) == UiAction::None
    }

    fn compute_shell_layout(&mut self) -> (Rect, Rect, Rect) {
        let key = (self.width.round() as u32, self.height.round() as u32);
        if self.layout_cache_key == Some(key) {
            return self.cached_shell_layout;
        }
        let [root, sidebar, main, header, body] = self.shell_nodes;
        if self
            .shell_tree
            .compute_layout(
                root,
                Size {
                    width: AvailableSpace::Definite(self.width),
                    height: AvailableSpace::Definite(self.height),
                },
            )
            .is_ok()
            && let (Ok(sb), Ok(mc), Ok(hd), Ok(bd)) = (
                self.shell_tree.layout(sidebar),
                self.shell_tree.layout(main),
                self.shell_tree.layout(header),
                self.shell_tree.layout(body),
            )
        {
            self.cached_shell_layout = (
                Rect::new(sb.location.x, sb.location.y, sb.size.width, sb.size.height),
                Rect::new(
                    mc.location.x + hd.location.x,
                    mc.location.y + hd.location.y,
                    hd.size.width,
                    hd.size.height,
                ),
                Rect::new(
                    mc.location.x + bd.location.x,
                    mc.location.y + bd.location.y,
                    bd.size.width,
                    bd.size.height,
                ),
            );
            self.layout_cache_key = Some(key);
        }
        self.cached_shell_layout
    }

    pub fn paint(&mut self, hwnd: HWND, state: &AppState) {
        self.release_inactive_tab_data();
        let t = self.theme;
        if self.painter.begin(hwnd, t.surface).is_err() {
            return;
        }

        self.hit_regions.clear();
        self.dbl_regions.clear();
        self.rclick_regions.clear();
        self.context_titles.clear();
        self.col_dividers.clear();
        self.col_menu_anchor = Rect::default();
        self.drawer_edge_x = None;
        self.drawer_panel_rect = Rect::default();
        self.active_ime_pos.set(None);
        self.history_hover_idx = None;
        self.text_input_rects.clear();
        self.pending_icons.clear();
        self.scrollbar_thumb = Rect::default();
        self.list_content_h = 0.0;
        self.drawer_viewport = Rect::default();
        self.drawer_content_h = 0.0;
        self.switch_counter = 0;

        let (sidebar_r, header_r, body_r) = self.compute_shell_layout();
        self.header_rect = header_r;

        if self.process_index_rev != state.view_rev {
            self.process_indices.clear();
            if let Some(snap) = &state.latest {
                self.process_indices
                    .extend(snap.processes.iter().enumerate().map(|(i, p)| (p.pid, i)));
            }
            self.process_index_rev = state.view_rev;
        }
        self.prepare_process_items(state);
        let proc_items = std::mem::take(&mut self.cached_proc_items);
        let proc_badge = if self.active_tab == ActiveTab::Processes {
            proc_items.len()
        } else {
            state.latest.as_ref().map_or(0, |s| s.processes.len())
        };
        self.draw_sidebar(sidebar_r, state, proc_badge);
        self.draw_header(header_r, state);

        let tab_fading = self.tab_fade < 0.999;
        let tab_t = 1.0 - (1.0 - self.tab_fade.clamp(0.0, 1.0)).powi(2);
        let tab_body = if tab_fading {
            let slide_y = ((1.0 - tab_t) * 8.0).round();
            self.painter.push_clip(body_r);
            Rect::new(
                body_r.x,
                body_r.y + slide_y,
                body_r.w,
                (body_r.h - slide_y).max(1.0),
            )
        } else {
            body_r
        };

        match self.active_tab {
            ActiveTab::Processes => self.draw_processes_tab(tab_body, state, &proc_items),
            ActiveTab::Performance => self.draw_performance_tab(tab_body, state),
            ActiveTab::Startup => self.draw_startup_tab(tab_body),
            ActiveTab::Users => self.draw_users_tab(tab_body, state),
            ActiveTab::Services => self.draw_services_tab(tab_body, state),
            ActiveTab::Hunter => self.draw_hunter_tab(tab_body, state),
            ActiveTab::MemoryCleaner => self.draw_memory_cleaner_tab(tab_body, state),
            ActiveTab::Settings => self.draw_settings_tab(tab_body, state),
        }
        if tab_fading {
            let veil_a = ((1.0 - tab_t) * 0.45).clamp(0.0, 0.45);
            if veil_a > 0.01 {
                self.painter
                    .fill_rect(body_r, fade_color(t.surface, veil_a));
            }
            self.painter.pop_clip();
        }
        self.cached_proc_items = proc_items;

        self.draw_scrollbar();

        if self.active_tab == ActiveTab::Processes
            && self.col_menu_open
            && self.col_menu_anchor.w > 0.0
        {
            self.draw_col_menu(state.tree_view);
        }

        if self.modal_progress > 0.01 {
            self.draw_run_modal();
        }

        if self.wait_chain_modal.is_some() {
            self.draw_wait_chain_modal();
        }

        if self.palette_open || self.palette_progress > 0.01 {
            self.draw_command_palette(state);
        }

        if self.menu_progress > 0.01 && self.context_menu.open {
            self.draw_context_menu();
        }

        if let Some(toast) = &self.status_toast {
            let alpha = self.toast_alpha.clamp(0.0, 1.0);
            if alpha > 0.02 {
                let tw = 264.0;
                let th = 30.0;
                let tr = Rect::new(self.width - tw - 18.0, self.height - th - 16.0, tw, th);
                let mut bg = t.ink;
                bg.a *= alpha;
                let mut fg = t.ink_inv;
                fg.a *= alpha;
                self.painter.fill_rounded_rect(tr, 8.0, bg);
                self.painter
                    .draw_text(toast, tr, FontStyle::Small, TextAlign::Center, fg);
            }
        }

        if self.close_modal_open {
            self.draw_close_modal();
        }

        self.painter.end();
    }

    fn draw_scrollbar(&mut self) {
        if self.list_viewport.h <= 0.0 || self.list_content_h <= self.list_viewport.h + 1.0 {
            return;
        }
        let t = self.theme;
        let max_scroll = (self.list_content_h - self.list_viewport.h).max(1.0);
        if self.scroll_offset > max_scroll {
            self.scroll_offset = max_scroll;
            self.scroll_target = max_scroll;
        }
        let ratio = (self.list_viewport.h / self.list_content_h).clamp(0.08, 1.0);
        let thumb_h = (self.list_viewport.h * ratio).max(28.0);
        let track_h = (self.list_viewport.h - thumb_h).max(1.0);
        let thumb_y = self.list_viewport.y + (self.scroll_offset / max_scroll) * track_h;
        let thumb_x = self.list_viewport.x + self.list_viewport.w - 8.0;
        let thumb = Rect::new(thumb_x, thumb_y, 4.5, thumb_h);
        let hovered = self.scrollbar_dragging || thumb.contains(self.hover_pos.0, self.hover_pos.1);
        let mut color = if hovered { t.text_3 } else { t.border_strong };
        color.a = if hovered { 0.75 } else { 0.55 };
        self.painter.fill_rounded_rect(thumb, 2.5, color);
        self.scrollbar_thumb = Rect::new(thumb.x - 4.0, thumb.y, 12.0, thumb.h);
    }

    fn draw_process_icon(&mut self, exe_path: &str, rect: Rect) {
        let t = self.theme;
        self.icon_key.clear();
        self.icon_key
            .extend(exe_path.chars().flat_map(char::to_lowercase));
        let pixels = if exe_path.is_empty() {
            Some(None)
        } else {
            self.icon_cache.get_cached_key(&self.icon_key)
        };
        match pixels {
            Some(Some(px)) => {
                self.painter.draw_icon(
                    &self.icon_key,
                    Some(px.as_ref()),
                    rect,
                    t.subtle,
                    t.border,
                    t.text_2,
                );
            }
            Some(None) => {
                self.painter
                    .draw_icon("", None, rect, t.subtle, t.border, t.text_2);
            }
            None => {
                if !self.pending_icon_set.contains(&self.icon_key) {
                    self.pending_icon_set.insert(self.icon_key.clone());
                    self.pending_icons.push(exe_path.to_owned());
                }
                self.painter
                    .draw_icon("", None, rect, t.subtle, t.border, t.text_2);
            }
        }
    }

    fn draw_sidebar(&mut self, r: Rect, state: &AppState, proc_count: usize) {
        let t = self.theme;
        self.painter.fill_rect(r, t.sidebar);
        self.painter.draw_line(
            (r.x + r.w).round() - 0.5,
            r.y,
            (r.x + r.w).round() - 0.5,
            r.y + r.h,
            1.0,
            t.border,
        );

        self.painter
            .fill_circle(r.x + 22.0, r.y + 22.0, 4.0, t.accent);
        self.painter.draw_text(
            "Velt",
            Rect::new(r.x + 34.0, r.y + 9.0, 120.0, 26.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );

        #[cfg(test)]
        self.sidebar_nav_rects.clear();

        let user_count = (!self.sessions.is_empty()).then_some(self.sessions.len());
        let svc_count = (!self.services.is_empty()).then_some(self.services.len());
        let port_count = state.latest.as_ref().map(|s| s.ports.len());

        let primary_nav = [
            (
                ActiveTab::Processes,
                SidebarIcon::Processes,
                "进程",
                Some(proc_count),
            ),
            (
                ActiveTab::Performance,
                SidebarIcon::Performance,
                "性能",
                None,
            ),
            (ActiveTab::Startup, SidebarIcon::Startup, "启动应用", None),
            (ActiveTab::Users, SidebarIcon::Users, "用户", user_count),
            (
                ActiveTab::Services,
                SidebarIcon::Services,
                "服务",
                svc_count,
            ),
        ];

        let mut active_indicator_y = None;
        let fallback_nav_y = self.target_nav_indicator_y();
        let nav_y = *self.nav_indicator_y.get_or_insert(fallback_nav_y);
        let nav_pill = Rect::new(r.x + 10.0, (nav_y - 7.5).round(), r.w - 20.0, 33.0);
        self.painter.fill_rounded_rect(nav_pill, 8.0, t.accent_soft);
        self.painter
            .stroke_rounded_rect(nav_pill, 8.0, 1.0, fade_color(t.accent, 0.20));

        self.painter.draw_text(
            "系统监控",
            Rect::new(r.x + 18.0, r.y + 48.0, r.w - 36.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let mut y = r.y + 68.0;
        for (tab, icon, label, badge) in primary_nav {
            let btn = Rect::new(r.x + 10.0, y, r.w - 20.0, 33.0);
            if self.active_tab == tab {
                active_indicator_y = Some(btn.y + 7.5);
            }
            self.draw_nav_button(btn, tab, icon, label, badge);
            y += 35.0;
        }

        let sep_y = (y + 5.0).round() + 0.5;
        self.painter
            .draw_line(r.x + 18.0, sep_y, r.x + r.w - 18.0, sep_y, 1.0, t.border);
        self.painter.draw_text(
            "实用工具",
            Rect::new(r.x + 18.0, y + 11.0, r.w - 36.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        y += 30.0;

        let hunter_badge = match self.hunter_mode {
            HunterMode::File if !self.hunter_lockers.is_empty() => Some(self.hunter_lockers.len()),
            _ => port_count,
        };
        let hunter_btn = Rect::new(r.x + 10.0, y, r.w - 20.0, 33.0);
        if self.active_tab == ActiveTab::Hunter {
            active_indicator_y = Some(hunter_btn.y + 7.5);
        }
        self.draw_nav_button(
            hunter_btn,
            ActiveTab::Hunter,
            SidebarIcon::Hunter,
            "占用与端口",
            hunter_badge,
        );
        y += 35.0;

        let cleaner_btn = Rect::new(r.x + 10.0, y, r.w - 20.0, 33.0);
        if self.active_tab == ActiveTab::MemoryCleaner {
            active_indicator_y = Some(cleaner_btn.y + 7.5);
        }
        self.draw_nav_button(
            cleaner_btn,
            ActiveTab::MemoryCleaner,
            SidebarIcon::MemoryCleaner,
            "内存清理",
            None,
        );

        let footer_y = (r.y + r.h - 68.0).round() + 0.5;
        self.painter
            .draw_line(r.x, footer_y, r.x + r.w, footer_y, 1.0, t.border);
        let settings_btn = Rect::new(r.x + 10.0, footer_y + 8.0, r.w - 20.0, 33.0);
        if self.active_tab == ActiveTab::Settings {
            active_indicator_y = Some(settings_btn.y + 7.5);
        }
        self.draw_nav_button(
            settings_btn,
            ActiveTab::Settings,
            SidebarIcon::Settings,
            "设置",
            None,
        );
        self.painter.draw_text(
            concat!("Velt v", env!("CARGO_PKG_VERSION")),
            Rect::new(r.x + 18.0, r.y + r.h - 22.0, r.w - 36.0, 14.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            fade_color(t.text_3, 0.72),
        );
        if matches!(
            self.update_status,
            UpdateStatus::Available { .. } | UpdateStatus::ReadyToRestart { .. }
        ) {
            let pill_r = Rect::new(
                settings_btn.x + settings_btn.w - 52.0,
                settings_btn.y + 8.0,
                42.0,
                17.0,
            );
            self.painter.fill_rounded_rect(pill_r, 8.5, t.accent_soft);
            self.painter.draw_text(
                "新版本",
                pill_r,
                FontStyle::Small,
                TextAlign::Center,
                t.accent,
            );
        }

        let fallback_y = self.target_nav_indicator_y();
        let _ = *self
            .nav_indicator_y
            .get_or_insert(active_indicator_y.unwrap_or(fallback_y));
    }

    fn draw_nav_button(
        &mut self,
        btn: Rect,
        tab: ActiveTab,
        icon: SidebarIcon,
        label: &str,
        badge: Option<usize>,
    ) {
        let t = self.theme;
        let active = self.active_tab == tab;
        let hovered = !self.run_modal_open
            && !self.context_menu.open
            && btn.contains(self.hover_pos.0, self.hover_pos.1);

        if !active && hovered {
            self.painter.fill_rounded_rect(btn, 8.0, t.hover);
        }

        let icon_rect = sidebar_icon_rect(btn, self.painter.font_scale());
        let fg = if active { t.text_1 } else { t.text_2 };
        self.painter.draw_sidebar_icon(icon, icon_rect, fg);

        let label_x = icon_rect.x + icon_rect.w + 8.0;
        let label_right = if badge.is_some() {
            btn.x + btn.w - 44.0
        } else {
            btn.x + btn.w - 10.0
        };
        self.painter.draw_text(
            label,
            Rect::new(label_x, btn.y, (label_right - label_x).max(0.0), btn.h),
            if active {
                FontStyle::BodyMedium
            } else {
                FontStyle::Body
            },
            TextAlign::Left,
            fg,
        );

        if let Some(cnt) = badge {
            self.painter.draw_text(
                format_text(&mut self.fmt_buf, format_args!("{cnt}")),
                Rect::new(btn.x + btn.w - 42.0, btn.y, 32.0, btn.h),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_3,
            );
        }

        #[cfg(test)]
        self.sidebar_nav_rects.push((tab, btn, icon_rect));

        self.hit_regions.push(HitRegion {
            rect: btn,
            action: UiAction::SelectTab(tab),
        });
    }

    fn draw_header(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        #[cfg(test)]
        self.header_control_rects.clear();
        let line_y = (r.y + r.h).round() - 0.5;
        self.painter
            .draw_line(r.x, line_y, r.x + r.w, line_y, 1.0, t.border);

        let cap_w = 44.0 * 3.0;
        let run_w = 98.0;
        let ctrl_h = 28.0;
        let ctrl_y = (r.y + (r.h - ctrl_h) * 0.5).round();
        let sep_x = (r.x + r.w - cap_w - 8.0).round() + 0.5;
        let run_r = Rect::new(sep_x - 8.0 - run_w, ctrl_y, run_w, ctrl_h);
        let spy_r = Rect::new(run_r.x - 8.0 - ctrl_h, ctrl_y, ctrl_h, ctrl_h);

        let crumb = self.active_tab.title();
        let crumb_w = 64.0;
        let crumb_r = Rect::new(r.x + 20.0, r.y, crumb_w, r.h);
        self.painter.draw_text(
            crumb,
            crumb_r,
            FontStyle::BodyMedium,
            TextAlign::Left,
            t.text_1,
        );
        #[cfg(test)]
        self.header_control_rects.push(crumb_r);

        let mut left_content_end = crumb_r.x + crumb_r.w;
        let show_run = run_r.x >= left_content_end + 8.0;
        let show_spy = show_run && spy_r.x >= left_content_end + 8.0;
        let right_edge = if show_spy {
            spy_r.x - 12.0
        } else if show_run {
            run_r.x - 12.0
        } else {
            sep_x - 12.0
        };

        let stat_w = 112.0;
        let div_x = (left_content_end + 4.0).round() + 0.5;
        let stat_x = div_x + 8.0;
        if stat_x + stat_w <= right_edge {
            self.painter.draw_line(
                div_x,
                ctrl_y + 7.0,
                div_x,
                ctrl_y + ctrl_h - 7.0,
                1.0,
                t.border_strong,
            );
            let stat_r = Rect::new(stat_x, ctrl_y, stat_w, ctrl_h);
            let stat_hov =
                !self.any_overlay_open() && stat_r.contains(self.hover_pos.0, self.hover_pos.1);
            if stat_hov {
                self.painter.fill_rounded_rect(stat_r, 8.0, t.hover);
            }
            let dot_c = if state.paused { t.amber } else { t.accent };
            self.painter
                .fill_circle(stat_r.x + 10.0, stat_r.y + stat_r.h * 0.5, 3.0, dot_c);
            let stat_text = if let Some(snap) = &state.latest {
                let s = &snap.summary;
                format_text(
                    &mut self.fmt_buf,
                    format_args!(
                        "{:>2.0}% · {:>4.1}G",
                        s.total_cpu_percent,
                        s.memory_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
                    ),
                )
            } else {
                "—% · —.-G"
            };
            self.painter.draw_text(
                stat_text,
                Rect::new(stat_r.x + 18.0, stat_r.y, stat_r.w - 22.0, stat_r.h),
                FontStyle::SmallMono,
                TextAlign::Left,
                if stat_hov { t.text_1 } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: stat_r,
                action: UiAction::SelectTab(ActiveTab::Performance),
            });
            left_content_end = stat_r.x + stat_r.w;
            #[cfg(test)]
            self.header_control_rects.push(stat_r);
        }

        if show_spy {
            self.draw_outline_btn_inner(
                spy_r,
                "",
                false,
                false,
                UiAction::StartWindowSpy,
                !self.any_overlay_open(),
                1.0,
                FontStyle::Small,
            );
            #[cfg(test)]
            self.header_control_rects.push(spy_r);
            let cx = (spy_r.x + spy_r.w * 0.5).round();
            let cy = (spy_r.y + spy_r.h * 0.5).round();
            self.painter.stroke_rounded_rect(
                Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0),
                5.0,
                1.1,
                t.text_2,
            );
            self.painter
                .draw_line(cx - 7.5, cy, cx - 3.0, cy, 1.1, t.text_2);
            self.painter
                .draw_line(cx + 3.0, cy, cx + 7.5, cy, 1.1, t.text_2);
            self.painter
                .draw_line(cx, cy - 7.5, cx, cy - 3.0, 1.1, t.text_2);
            self.painter
                .draw_line(cx, cy + 3.0, cx, cy + 7.5, 1.1, t.text_2);
        }

        if show_run {
            self.draw_outline_btn(run_r, "+ 运行新任务", false, false, UiAction::OpenRunModal);
            #[cfg(test)]
            self.header_control_rects.push(run_r);
        }
        self.painter
            .draw_line(sep_x, r.y + 15.0, sep_x, r.y + 29.0, 1.0, t.border_strong);

        let cap_x = r.x + r.w - cap_w;
        let caps = [
            ("─", UiAction::WinMinimize, false),
            ("☐", UiAction::WinMaximize, false),
            ("✕", UiAction::WinClose, true),
        ];
        for (i, (glyph, action, is_close)) in caps.into_iter().enumerate() {
            let cr = Rect::new(cap_x + i as f32 * 44.0, r.y, 44.0, r.h - 1.0);
            let hovered =
                !self.any_overlay_open() && cr.contains(self.hover_pos.0, self.hover_pos.1);
            if hovered {
                self.painter
                    .fill_rect(cr, if is_close { t.danger } else { t.hover });
            }
            self.painter.draw_text(
                glyph,
                cr,
                FontStyle::Small,
                TextAlign::Center,
                if hovered && is_close {
                    t.ink_inv
                } else {
                    t.text_2
                },
            );
            self.hit_regions.push(HitRegion { rect: cr, action });
            #[cfg(test)]
            self.header_control_rects.push(cr);
        }

        let left_edge = left_content_end + 12.0;
        let avail = (right_edge - left_edge).max(0.0);
        if avail >= 120.0 {
            let max_w = if self.search_focused { 400.0 } else { 360.0 };
            let search_w = avail.min(max_w);
            let search_x = safe_clamp(
                r.x + (r.w - search_w) * 0.5,
                left_edge,
                right_edge - search_w,
            )
            .round();
            let search_r = Rect::new(search_x, ctrl_y, search_w, ctrl_h);
            self.search_rect = search_r;
            self.text_input_rects.push(search_r);

            self.painter.fill_rounded_rect(
                search_r,
                8.0,
                if self.search_focused {
                    t.surface
                } else {
                    t.subtle
                },
            );
            self.painter.stroke_rounded_rect(
                search_r,
                8.0,
                1.0,
                if self.search_focused {
                    t.accent
                } else {
                    t.border
                },
            );

            let has_query = !state.search_query.is_empty();
            let pal_btn_r = Rect::new(search_r.x + search_r.w - 36.0, search_r.y + 5.0, 28.0, 18.0);
            let pal_hov = !self.any_overlay_open()
                && !self.col_menu_open
                && pal_btn_r.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter.fill_rounded_rect(
                pal_btn_r,
                5.0,
                if pal_hov { t.hover } else { t.surface },
            );
            self.painter
                .stroke_rounded_rect(pal_btn_r, 5.0, 1.0, t.border);
            self.painter.draw_text(
                "⌘K",
                pal_btn_r,
                FontStyle::SmallMono,
                TextAlign::Center,
                if pal_hov { t.text_1 } else { t.text_3 },
            );

            let text_right_pad = if has_query { 64.0 } else { 42.0 };
            let placeholder = match self.active_tab {
                ActiveTab::Processes => "搜索进程名、PID 或描述...",
                ActiveTab::Hunter => "搜索路径、:端口 或协议关键字...",
                ActiveTab::Services => "搜索服务名或显示名称...",
                _ => "搜索进程、端口或 ⌘K 执行指令...",
            };
            let search_inner = Rect::new(
                search_r.x + 12.0,
                search_r.y,
                (search_r.w - 12.0 - text_right_pad).max(0.0),
                search_r.h,
            );
            self.search_text_rect = search_inner;
            self.sync_search_caret_bounds(&state.search_query);
            let sel_range = self.search_selection_range(state.search_query.len());
            self.draw_text_with_caret_sel(
                &state.search_query,
                placeholder,
                search_inner,
                FontStyle::Small,
                self.search_focused,
                1.0,
                Some((self.search_caret, sel_range)),
            );
            let focus_w = if has_query {
                (pal_btn_r.x - 24.0 - search_r.x).max(0.0)
            } else {
                (pal_btn_r.x - 2.0 - search_r.x).max(0.0)
            };
            self.hit_regions.push(HitRegion {
                rect: Rect::new(search_r.x, search_r.y, focus_w, search_r.h),
                action: UiAction::FocusSearch,
            });
            if has_query {
                let clear_r = Rect::new(pal_btn_r.x - 22.0, search_r.y + 5.0, 18.0, 18.0);
                let clear_hovered = !self.any_overlay_open()
                    && !self.col_menu_open
                    && clear_r.contains(self.hover_pos.0, self.hover_pos.1);
                self.painter.fill_rounded_rect(
                    clear_r,
                    9.0,
                    if clear_hovered { t.selected } else { t.track },
                );
                self.painter.draw_text(
                    "×",
                    clear_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    if clear_hovered { t.text_1 } else { t.text_2 },
                );
                self.hit_regions.push(HitRegion {
                    rect: clear_r,
                    action: UiAction::ClearSearch,
                });
            }
            self.hit_regions.push(HitRegion {
                rect: pal_btn_r,
                action: UiAction::OpenPalette,
            });
            #[cfg(test)]
            self.header_control_rects.push(search_r);
        } else {
            self.search_rect = Rect::default();
            self.search_text_rect = Rect::default();
        }
    }

    fn draw_processes_tab(&mut self, r: Rect, state: &AppState, items: &[ProcessListItem]) {
        let kpi_r = Rect::new(r.x, r.y, r.w, KPI_H);
        self.draw_kpi_strip(kpi_r, state);

        let sub_r = Rect::new(r.x, kpi_r.y + kpi_r.h, r.w, SUBBAR_H);
        self.draw_process_subbar(sub_r, state);

        let work_y = sub_r.y + sub_r.h;
        let work_h = (r.y + r.h - work_y).max(1.0);
        let is_pro = state.mode == ViewMode::Pro;

        let anim_drawer_w = (self.drawer_width * self.drawer_progress).round();
        let list_w = (r.w - anim_drawer_w).max(200.0);
        let key = (state.view_rev, state.selected_pid);
        if self.selected_row_key != Some(key) {
            self.selected_row_index = state.selected_pid.and_then(|pid| {
                items
                    .iter()
                    .position(|i| i.category_header.is_none() && i.row.pid == pid)
            });
            self.selected_row_key = Some(key);
        }
        let selected_idx = self.selected_row_index;
        let dock_target = if selected_idx.is_some() && work_h > 140.0 {
            40.0
        } else {
            0.0
        };
        let dock_h = if dock_target > 0.0 || self.dock_progress > 0.01 {
            (40.0 * self.dock_progress).round()
        } else {
            0.0
        };
        let list_r = Rect::new(r.x, work_y, list_w, (work_h - dock_h).max(1.0));
        self.draw_process_list(list_r, state, items, is_pro);
        if let Some(idx) = selected_idx
            && dock_h >= 6.0
        {
            let dock_clip = Rect::new(r.x, list_r.y + list_r.h, list_w, dock_h);
            let dock_r = Rect::new(r.x, list_r.y + list_r.h, list_w, 40.0);
            self.painter.push_clip(dock_clip);
            self.draw_process_context_dock(dock_r, &items[idx].row, is_pro);
            self.painter.pop_clip();
        }

        if anim_drawer_w >= 8.0 {
            let dw = self.drawer_width.min((r.w - 200.0).max(260.0));
            let drawer_r = Rect::new(r.x + list_w, work_y, dw, work_h);
            self.drawer_edge_x = Some((drawer_r.x, drawer_r.y, drawer_r.y + drawer_r.h));
            self.draw_pro_drawer(drawer_r, state, items);
        }
    }

    fn draw_kpi_strip(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let line_y = (r.y + r.h).round() - 0.5;
        self.painter
            .draw_line(r.x, line_y, r.x + r.w, line_y, 1.0, t.border);

        if self.kpi_key != Some(state.view_rev) {
            let (cpu_v, cpu_s, mem_v, mem_s, dsk_v, dsk_s, net_v) =
                if let Some(snap) = &state.latest {
                    let s = &snap.summary;
                    let mem_used_gb = s.memory_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let mem_tot_gb = s.memory_total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                    let dsk_mb = s.disk_total_bytes_per_sec as f64 / (1024.0 * 1024.0);
                    let net_mb = (s.net_rx_bytes_per_sec + s.net_tx_bytes_per_sec) as f64
                        / (1024.0 * 1024.0);
                    (
                        format!("{:.1}%", s.total_cpu_percent),
                        format!("{:.2} GHz", s.cpu_mhz as f64 / 1000.0),
                        format!("{mem_used_gb:.1} GB"),
                        format!("/ {mem_tot_gb:.1} GB"),
                        if s.telemetry_pending {
                            "待采样".to_owned()
                        } else {
                            format!("{:.1}%", s.disk_active_percent)
                        },
                        if s.telemetry_pending {
                            "—".to_owned()
                        } else {
                            format!("{dsk_mb:.1} MB/s")
                        },
                        if s.telemetry_pending {
                            "—".to_owned()
                        } else {
                            format!("{net_mb:.1} MB/s")
                        },
                    )
                } else {
                    (
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                    )
                };

            self.kpi_text = [
                (cpu_v, cpu_s),
                (mem_v, mem_s),
                (dsk_v, dsk_s),
                (net_v, "实时".to_owned()),
            ];

            self.kpi_key = Some(state.view_rev);
        }
        let (cpu_pct, mem_pct, dsk_pct, net_pct) = if let Some(snap) = &state.latest {
            let s = &snap.summary;
            let mp = if s.memory_total_bytes > 0 {
                (s.memory_used_bytes as f32 / s.memory_total_bytes as f32) * 100.0
            } else {
                0.0
            };
            let dp = if s.telemetry_pending {
                0.0
            } else {
                s.disk_active_percent.clamp(0.0, 100.0)
            };
            let np = ((s.net_rx_bytes_per_sec + s.net_tx_bytes_per_sec) as f32
                / (20.0 * 1024.0 * 1024.0)
                * 100.0)
                .clamp(0.0, 100.0);
            (s.total_cpu_percent.clamp(0.0, 100.0), mp, dp, np)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        self.kpi_pct_targets = [cpu_pct, mem_pct, dsk_pct, net_pct];
        let kpi_meta = [
            ("CPU", PerfMetric::Cpu, MetricKind::Cpu),
            ("内存", PerfMetric::Memory, MetricKind::Memory),
            ("磁盘", PerfMetric::Disk, MetricKind::Disk),
            ("网络", PerfMetric::Network, MetricKind::Network),
        ];
        let mut cpu_hist_buf = [0.0f32; 60];
        let mut mem_hist_buf = [0.0f32; 60];
        let mut dsk_hist_buf = [0.0f32; 60];
        let mut net_hist_buf = [0.0f32; 60];
        let cpu_hist = state.cpu_history.copy_values(&mut cpu_hist_buf);
        let mem_hist = state.mem_history.copy_values(&mut mem_hist_buf);
        let dsk_hist = state.disk_history.copy_values(&mut dsk_hist_buf);
        let net_hist = state.net_history.copy_values(&mut net_hist_buf);
        let kpi_series: [(&[f32], f32); 4] = [
            (cpu_hist, 100.0),
            (mem_hist, 100.0),
            (dsk_hist, 50.0),
            (net_hist, 10.0),
        ];
        let pad_x = 16.0;
        let gap = 10.0;
        let card_w = ((r.w - pad_x * 2.0 - gap * 3.0) / 4.0).max(60.0);
        let card_h = (r.h - 12.0).max(60.0);
        for (i, ((val, sub), (lbl, pmetric, mkind))) in
            self.kpi_text.iter().zip(kpi_meta).enumerate()
        {
            let card_x = (r.x + pad_x + i as f32 * (card_w + gap)).round();
            let cell_r = Rect::new(card_x, r.y + 6.0, card_w.floor(), card_h);
            let hov =
                !self.any_overlay_open() && cell_r.contains(self.hover_pos.0, self.hover_pos.1);
            let mcol = t.metric_color(mkind);
            self.painter
                .fill_rounded_rect(cell_r, 9.0, if hov { t.hover } else { t.panel });
            self.painter.stroke_rounded_rect(
                cell_r,
                9.0,
                1.0,
                if hov { t.border_strong } else { t.border },
            );

            let inner_x = cell_r.x + 12.0;
            let inner_w = (cell_r.w - 24.0).max(24.0);
            self.painter
                .fill_circle(inner_x + 3.5, cell_r.y + 15.5, 3.0, mcol);
            self.painter.draw_text(
                lbl,
                Rect::new(inner_x + 11.0, cell_r.y + 8.0, 48.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            let (s_vals, s_max) = kpi_series[i];
            let spark_w = 50.0;
            if inner_w > 104.0 {
                let tail = if s_vals.len() > 16 {
                    &s_vals[s_vals.len() - 16..]
                } else {
                    s_vals
                };
                self.painter.draw_sparkline(
                    Rect::new(inner_x + inner_w - spark_w, cell_r.y + 9.0, spark_w, 14.0),
                    tail,
                    s_max,
                    1.5,
                    mcol,
                );
            }
            let val_w = (inner_w * 0.58).max(56.0);
            self.painter.draw_text(
                val,
                Rect::new(inner_x, cell_r.y + 27.0, val_w, 24.0),
                FontStyle::KpiValue,
                TextAlign::Left,
                t.text_1,
            );
            if inner_w > 96.0 {
                self.painter.draw_text(
                    sub,
                    Rect::new(
                        inner_x + val_w,
                        cell_r.y + 31.0,
                        (inner_w - val_w).max(12.0),
                        18.0,
                    ),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    t.text_3,
                );
            }
            let bar_y = (cell_r.y + cell_r.h - 10.0).round();
            self.painter
                .fill_rounded_rect(Rect::new(inner_x, bar_y, inner_w, 3.5), 1.75, t.track);
            let anim_pct = self.anim_kpi_pct[i].clamp(0.0, 100.0);
            let fill_w = (inner_w * (anim_pct / 100.0)).max(if anim_pct > 0.5 { 2.0 } else { 0.0 });
            if fill_w > 0.0 {
                let bar_c = if anim_pct > 90.0 {
                    t.danger
                } else if anim_pct > 75.0 {
                    t.amber
                } else {
                    mcol
                };
                self.painter
                    .fill_rounded_rect(Rect::new(inner_x, bar_y, fill_w, 3.5), 1.75, bar_c);
            }
            self.hit_regions.push(HitRegion {
                rect: cell_r,
                action: UiAction::JumpPerfMetric(pmetric),
            });
        }
    }

    fn draw_process_context_dock(&mut self, r: Rect, row: &ProcessRow, is_pro: bool) {
        let t = self.theme;
        self.painter.fill_rect(r, t.panel);
        let top_y = r.y.round() + 0.5;
        self.painter
            .draw_line(r.x, top_y, r.x + r.w, top_y, 1.0, t.border);

        let btn_y = (r.y + (r.h - 26.0) * 0.5).round();
        let end_r = Rect::new(r.x + r.w - 18.0 - 74.0, btn_y, 74.0, 26.0);
        let sep_x = (end_r.x - 10.0).round() + 0.5;
        let mut cursor_x = sep_x - 10.0;

        if is_pro {
            let insp_r = Rect::new(cursor_x - 58.0, btn_y, 58.0, 26.0);
            self.draw_outline_btn(
                insp_r,
                "检查器",
                self.drawer_open,
                false,
                UiAction::ToggleDrawer,
            );
            cursor_x = insp_r.x - 6.0;
        }
        let eco_r = Rect::new(cursor_x - 66.0, btn_y, 66.0, 26.0);
        self.draw_outline_btn(
            eco_r,
            "效率模式",
            row.is_efficiency_mode,
            false,
            UiAction::SetEfficiencyModePid(row.pid, !row.is_efficiency_mode),
        );
        cursor_x = eco_r.x - 6.0;

        let susp_r = Rect::new(cursor_x - 54.0, btn_y, 54.0, 26.0);
        self.draw_outline_btn(
            susp_r,
            if row.is_suspended { "恢复" } else { "挂起" },
            row.is_suspended,
            false,
            UiAction::ToggleSuspendSelected,
        );
        self.painter.draw_line(
            sep_x,
            btn_y + 5.0,
            sep_x,
            btn_y + 21.0,
            1.0,
            t.border_strong,
        );
        self.draw_outline_btn(end_r, "结束任务", false, true, UiAction::EndSelected);

        let icon_r = Rect::new(r.x + 18.0, (r.y + (r.h - 18.0) * 0.5).round(), 18.0, 18.0);
        self.draw_process_icon(&row.exe_path, icon_r);

        let info_x = icon_r.x + 26.0;
        let info_w = (susp_r.x - 12.0 - info_x).max(40.0);
        let mem_mb = row.memory_bytes as f64 / (1024.0 * 1024.0);
        let summary = format_text(
            &mut self.fmt_buf,
            format_args!(
                "{}  ·  PID {}  ·  CPU {:.1}%  ·  {:.1} MB",
                row.name, row.pid, row.cpu_percent, mem_mb
            ),
        );
        self.painter.draw_text(
            summary,
            Rect::new(info_x, r.y, info_w, r.h),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_2,
        );
    }

    fn draw_process_subbar(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let line_y = (r.y + r.h).round() - 0.5;
        self.painter
            .draw_line(r.x, line_y, r.x + r.w, line_y, 1.0, t.border);

        // Left: borderless underline filter tabs with cached live counts
        if self.subbar_counts_key != Some(state.view_rev) {
            self.cached_subbar_counts = if let Some(snap) = state.latest.as_ref() {
                let mut app = 0usize;
                let mut bg = 0usize;
                let mut sys = 0usize;
                let mut high = 0usize;
                for p in &snap.processes {
                    if p.group == velt_core::ProcessGroup::App {
                        app += 1;
                    } else if p.group == velt_core::ProcessGroup::Background {
                        bg += 1;
                    }
                    if p.category == velt_core::ProcessCategory::Windows
                        || p.group == velt_core::ProcessGroup::System
                    {
                        sys += 1;
                    }
                    if p.cpu_percent >= 3.0 || p.private_working_set >= 512 * 1024 * 1024 {
                        high += 1;
                    }
                }
                (true, snap.processes.len(), app, bg, sys, high)
            } else {
                (false, 0, 0, 0, 0, 0)
            };
            self.subbar_counts_key = Some(state.view_rev);
        }
        let (has_snap, all_cnt, app_cnt, bg_cnt, sys_cnt, high_cnt) = self.cached_subbar_counts;
        let show_counts = has_snap && r.w >= 680.0;
        let filters = [
            (
                ProcessFilter::All,
                "全部",
                all_cnt,
                if show_counts { 68.0 } else { 48.0 },
            ),
            (
                ProcessFilter::App,
                "应用",
                app_cnt,
                if show_counts { 64.0 } else { 48.0 },
            ),
            (
                ProcessFilter::Background,
                "后台",
                bg_cnt,
                if show_counts { 68.0 } else { 48.0 },
            ),
            (
                ProcessFilter::System,
                "系统应用",
                sys_cnt,
                if show_counts { 88.0 } else { 64.0 },
            ),
            (
                ProcessFilter::HighUsage,
                "高占用",
                high_cnt,
                if show_counts { 76.0 } else { 60.0 },
            ),
        ];

        let mut x = r.x + 16.0;
        let mut target_ul = (x + 8.0, 32.0);
        for (f, lbl, cnt, w) in filters {
            let br = Rect::new(x, r.y, w, r.h - 1.0);
            let active = state.filter == f;
            let hovered = !self.any_overlay_open()
                && !self.col_menu_open
                && br.contains(self.hover_pos.0, self.hover_pos.1);
            let tab_txt = if show_counts {
                format_text(&mut self.fmt_buf, format_args!("{lbl} {cnt}"))
            } else {
                lbl
            };
            self.painter.draw_text(
                tab_txt,
                br,
                if active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Small
                },
                TextAlign::Center,
                if active || hovered {
                    t.text_1
                } else {
                    t.text_2
                },
            );
            if active {
                target_ul = (br.x + 8.0, (br.w - 16.0).max(12.0));
            }
            self.hit_regions.push(HitRegion {
                rect: br,
                action: UiAction::SetFilter(f),
            });
            x += w + 4.0;
        }
        self.filter_underline_target = target_ul;
        let ul_x = *self.filter_underline_x.get_or_insert(target_ul.0);
        let ul_w = *self.filter_underline_w.get_or_insert(target_ul.1);
        self.painter.fill_rounded_rect(
            Rect::new(ul_x.round(), r.y + r.h - 2.5, ul_w.round(), 2.0),
            1.0,
            t.accent,
        );

        // Right: streamlined 3-control cluster (Normal|Pro + View menu + Live/Paused pill)
        let ctrl_y = (r.y + (r.h - 26.0) * 0.5).round();
        let pause_w = 64.0;
        let pause_r = Rect::new(r.x + r.w - 20.0 - pause_w, ctrl_y, pause_w, 26.0);
        let pause_hov = !self.any_overlay_open()
            && !self.col_menu_open
            && pause_r.contains(self.hover_pos.0, self.hover_pos.1);
        let pause_bg = if state.paused {
            D2D1_COLOR_F {
                r: t.amber.r,
                g: t.amber.g,
                b: t.amber.b,
                a: 0.14,
            }
        } else if pause_hov {
            t.hover
        } else {
            t.subtle
        };
        self.painter.fill_rounded_rect(pause_r, 13.0, pause_bg);
        self.painter.stroke_rounded_rect(
            pause_r,
            13.0,
            1.0,
            if state.paused { t.amber } else { t.border },
        );
        self.painter.fill_circle(
            pause_r.x + 11.0,
            pause_r.y + 13.0,
            3.0,
            if state.paused { t.amber } else { t.accent },
        );
        let sample_lbl = if state.paused {
            "已冻结"
        } else {
            match self.sample_interval_ms {
                500 => "0.5s",
                2000 => "2.0s",
                _ => "1.0s",
            }
        };
        self.painter.draw_text(
            sample_lbl,
            Rect::new(pause_r.x + 18.0, pause_r.y, pause_r.w - 22.0, pause_r.h),
            FontStyle::SmallMono,
            TextAlign::Left,
            if state.paused { t.amber } else { t.text_2 },
        );
        self.hit_regions.push(HitRegion {
            rect: pause_r,
            action: UiAction::TogglePause,
        });

        let view_lbl = if state.tree_view {
            "视图·树 ▾"
        } else {
            "视图 ▾"
        };
        let view_w = if state.tree_view { 74.0 } else { 62.0 };
        let cols_r = Rect::new(pause_r.x - 8.0 - view_w, ctrl_y, view_w, 26.0);
        self.draw_outline_btn(
            cols_r,
            view_lbl,
            self.col_menu_open || state.tree_view,
            false,
            UiAction::ToggleColMenu,
        );
        if self.col_menu_open {
            self.col_menu_anchor = cols_r;
        }

        let seg_r = Rect::new(cols_r.x - 8.0 - 96.0, ctrl_y, 96.0, 26.0);
        self.painter.fill_rounded_rect(seg_r, 7.0, t.track);
        let n_r = Rect::new(seg_r.x + 2.0, seg_r.y + 2.0, 45.0, 22.0);
        let p_r = Rect::new(seg_r.x + 49.0, seg_r.y + 2.0, 45.0, 22.0);
        if state.mode == ViewMode::Normal {
            self.painter.fill_rounded_rect(n_r, 5.0, t.surface);
        } else {
            self.painter.fill_rounded_rect(p_r, 5.0, t.surface);
        }
        self.painter.draw_text(
            "普通",
            n_r,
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
            p_r,
            FontStyle::Small,
            TextAlign::Center,
            if state.mode == ViewMode::Pro {
                t.text_1
            } else {
                t.text_2
            },
        );
        self.hit_regions.push(HitRegion {
            rect: n_r,
            action: UiAction::SetMode(ViewMode::Normal),
        });
        self.hit_regions.push(HitRegion {
            rect: p_r,
            action: UiAction::SetMode(ViewMode::Pro),
        });
    }

    fn draw_process_list(
        &mut self,
        r: Rect,
        state: &AppState,
        items: &[ProcessListItem],
        is_pro: bool,
    ) {
        let t = self.theme;
        let hdr_r = Rect::new(
            r.x + 20.0,
            r.y + 4.0,
            (r.w - 40.0).max(40.0),
            COLHDR_H - 4.0,
        );

        let pid_w = if is_pro { self.col_w(0, 0, 60.0) } else { 0.0 };
        let status_w = if self.show_col_status {
            self.col_w(0, 1, 78.0)
        } else {
            0.0
        };
        let cpu_w = self.col_w(0, 2, if is_pro { 62.0 } else { 66.0 });
        let gpu_w = if self.show_col_gpu {
            self.col_w(0, 3, 56.0)
        } else {
            0.0
        };
        let mem_w = self.col_w(0, 4, if is_pro { 82.0 } else { 86.0 });
        let disk_w = if self.show_col_disk {
            self.col_w(0, 5, 76.0)
        } else {
            0.0
        };
        let net_w = if self.show_col_net {
            self.col_w(0, 6, 68.0)
        } else {
            0.0
        };
        let thr_w = if self.show_col_threads {
            self.col_w(0, 7, 78.0)
        } else {
            0.0
        };
        let port_w = if is_pro { 58.0 } else { 0.0 };
        let fixed_w = pid_w + status_w + cpu_w + gpu_w + mem_w + disk_w + net_w + thr_w + port_w;
        let name_w = (hdr_r.w - fixed_w).max(90.0);

        self.draw_sortable_col_header(
            state,
            SortColumn::Name,
            "名称",
            Rect::new(hdr_r.x, hdr_r.y, name_w, hdr_r.h),
            FontStyle::Small,
            TextAlign::Left,
            false,
            true,
        );
        let mut cx = hdr_r.x + name_w;
        let mut prev_col: Option<ColSide> = None;
        if is_pro {
            let cur = ColSide {
                col_idx: 0,
                default_w: 60.0,
                min_w: 56.0,
                max_w: 320.0,
            };
            self.push_col_divider(cx, hdr_r, 0, prev_col, Some(cur));
            prev_col = Some(cur);
            self.draw_sortable_col_header(
                state,
                SortColumn::Pid,
                "PID",
                Rect::new(cx, hdr_r.y, pid_w, hdr_r.h),
                FontStyle::SmallMono,
                TextAlign::Center,
                true,
                true,
            );
            cx += pid_w;
        }
        if self.show_col_status {
            let cur = ColSide {
                col_idx: 1,
                default_w: 78.0,
                min_w: 56.0,
                max_w: 320.0,
            };
            self.push_col_divider(cx, hdr_r, 0, prev_col, Some(cur));
            prev_col = Some(cur);
            self.draw_sortable_col_header(
                state,
                SortColumn::Status,
                "状态",
                Rect::new(cx, hdr_r.y, status_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Center,
                true,
                true,
            );
            cx += status_w;
        }
        let cpu_col = ColSide {
            col_idx: 2,
            default_w: 64.0,
            min_w: 56.0,
            max_w: 320.0,
        };
        self.push_col_divider(cx, hdr_r, 0, prev_col, Some(cpu_col));
        prev_col = Some(cpu_col);
        self.draw_sortable_col_header(
            state,
            SortColumn::Cpu,
            "CPU",
            Rect::new(cx, hdr_r.y, cpu_w, hdr_r.h),
            FontStyle::Small,
            TextAlign::Center,
            true,
            true,
        );
        cx += cpu_w;
        if self.show_col_gpu {
            let cur = ColSide {
                col_idx: 3,
                default_w: 56.0,
                min_w: 56.0,
                max_w: 320.0,
            };
            self.push_col_divider(cx, hdr_r, 0, prev_col, Some(cur));
            prev_col = Some(cur);
            self.draw_sortable_col_header(
                state,
                SortColumn::Gpu,
                "GPU",
                Rect::new(cx, hdr_r.y, gpu_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Center,
                true,
                true,
            );
            cx += gpu_w;
        }
        let mem_col = ColSide {
            col_idx: 4,
            default_w: 84.0,
            min_w: 56.0,
            max_w: 320.0,
        };
        self.push_col_divider(cx, hdr_r, 0, prev_col, Some(mem_col));
        prev_col = Some(mem_col);
        let mem_has_right =
            self.show_col_disk || self.show_col_net || self.show_col_threads || is_pro;
        self.draw_sortable_col_header(
            state,
            SortColumn::Memory,
            "内存",
            Rect::new(cx, hdr_r.y, mem_w, hdr_r.h),
            FontStyle::Small,
            TextAlign::Center,
            true,
            mem_has_right,
        );
        cx += mem_w;
        if self.show_col_disk {
            let cur = ColSide {
                col_idx: 5,
                default_w: 76.0,
                min_w: 56.0,
                max_w: 320.0,
            };
            self.push_col_divider(cx, hdr_r, 0, prev_col, Some(cur));
            prev_col = Some(cur);
            let disk_has_right = self.show_col_net || self.show_col_threads || is_pro;
            self.draw_sortable_col_header(
                state,
                SortColumn::Disk,
                "磁盘",
                Rect::new(cx, hdr_r.y, disk_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Center,
                true,
                disk_has_right,
            );
            cx += disk_w;
        }
        if self.show_col_net {
            let cur = ColSide {
                col_idx: 6,
                default_w: 68.0,
                min_w: 56.0,
                max_w: 320.0,
            };
            self.push_col_divider(cx, hdr_r, 0, prev_col, Some(cur));
            prev_col = Some(cur);
            let net_has_right = self.show_col_threads || is_pro;
            self.draw_sortable_col_header(
                state,
                SortColumn::Net,
                "网络",
                Rect::new(cx, hdr_r.y, net_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Center,
                true,
                net_has_right,
            );
            cx += net_w;
        }
        if self.show_col_threads {
            let cur = ColSide {
                col_idx: 7,
                default_w: 78.0,
                min_w: 56.0,
                max_w: 320.0,
            };
            self.push_col_divider(cx, hdr_r, 0, prev_col, Some(cur));
            self.draw_sortable_col_header(
                state,
                SortColumn::Threads,
                "线程/句柄",
                Rect::new(cx, hdr_r.y, thr_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Center,
                true,
                is_pro,
            );
            cx += thr_w;
        }
        if is_pro {
            self.draw_static_col_divider(cx, hdr_r);
            self.draw_sortable_col_header(
                state,
                SortColumn::Port,
                "端口",
                Rect::new(cx, hdr_r.y, port_w, hdr_r.h),
                FontStyle::Small,
                TextAlign::Center,
                true,
                false,
            );
        }

        let list_y = r.y + COLHDR_H;
        let list_h = (r.y + r.h - list_y).max(1.0);
        self.list_viewport = Rect::new(r.x, list_y, r.w, list_h);
        let stride = self.row_height() + 1.0;
        self.list_content_h = items.len() as f32 * stride + 8.0;
        self.clamp_list_scroll(list_h, self.list_content_h);

        let first_idx = (self.scroll_offset / stride).floor().max(0.0) as usize;
        let visible_cnt = ((list_h / stride).ceil() as usize) + 2;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(self.list_viewport);

        for (offset_i, item) in items.iter().enumerate().skip(first_idx).take(visible_cnt) {
            let ry = (list_y + 2.0 + (offset_i as f32) * stride - self.scroll_offset).round();
            if ry + self.row_height() < list_y || ry > r.y + r.h {
                continue;
            }
            if let Some(header) = item.category_header {
                let rr = Rect::new(r.x + 10.0, ry, r.w - 22.0, self.row_height());
                let hovered = !self.any_overlay_open()
                    && !self.col_menu_open
                    && rr.contains(self.hover_pos.0, self.hover_pos.1);
                self.hit_regions.push(HitRegion {
                    rect: rr,
                    action: UiAction::ToggleCategory(header.category),
                });
                if hovered {
                    self.painter.fill_rounded_rect(rr, 8.0, t.hover);
                }
                self.painter.draw_text(
                    if header.collapsed { "▸" } else { "▾" },
                    Rect::new(rr.x + 10.0, rr.y, 16.0, rr.h),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
                let label = format_text(
                    &mut self.fmt_buf,
                    format_args!("{} ({})", header.category.label(), header.count),
                );
                self.painter.draw_text(
                    label,
                    Rect::new(rr.x + 28.0, rr.y, (rr.w - 40.0).max(60.0), rr.h),
                    FontStyle::BodyMedium,
                    TextAlign::Left,
                    t.text_2,
                );
                let line_y = (rr.y + rr.h).round() - 0.5;
                self.painter.draw_line(
                    rr.x + 10.0,
                    line_y,
                    rr.x + rr.w - 10.0,
                    line_y,
                    1.0,
                    t.border,
                );
                continue;
            }
            let row = &item.row;
            let rr = Rect::new(r.x + 10.0, ry, r.w - 22.0, self.row_height());
            self.hit_regions.push(HitRegion {
                rect: rr,
                action: UiAction::SelectProcess(row.pid),
            });
            let ctx_selected = self.is_context_pid(row.pid);
            let selected = state.selected_pid == Some(row.pid) || ctx_selected;
            let hovered = !self.run_modal_open
                && !self.context_menu.open
                && rr.contains(self.hover_pos.0, self.hover_pos.1);

            if selected {
                self.painter.fill_rounded_rect(rr, 8.0, t.selected);
                if ctx_selected {
                    self.draw_row_accent(rr);
                }
            } else if item.lifecycle == LifecycleState::New {
                self.painter.fill_rounded_rect(
                    rr,
                    8.0,
                    D2D1_COLOR_F {
                        r: 0.09,
                        g: 0.64,
                        b: 0.29,
                        a: 0.11,
                    },
                );
            } else if item.lifecycle == LifecycleState::Exited {
                self.painter.fill_rounded_rect(
                    rr,
                    8.0,
                    D2D1_COLOR_F {
                        r: 0.86,
                        g: 0.15,
                        b: 0.15,
                        a: 0.10,
                    },
                );
            } else if hovered {
                self.painter.fill_rounded_rect(rr, 8.0, t.hover);
            }

            let indent = if item.is_group_child {
                22.0
            } else if state.tree_view {
                (row.depth as f32) * 16.0
            } else {
                0.0
            };
            let cell_x = rr.x + 10.0 + indent;

            if item.has_children {
                let chev_r = Rect::new(cell_x, rr.y + 10.0, 16.0, 16.0);
                let chev_hit = Rect::new(cell_x - 4.0, rr.y + 2.0, 24.0, (rr.h - 4.0).max(18.0));
                self.painter.draw_text(
                    if item.is_expanded { "▾" } else { "▸" },
                    chev_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
                self.hit_regions.push(HitRegion {
                    rect: chev_hit,
                    action: UiAction::ToggleExpandPid(row.pid),
                });
            } else if item.is_group_child || (state.tree_view && row.depth > 0) {
                self.painter.draw_text(
                    "└",
                    Rect::new(cell_x, rr.y, 16.0, rr.h),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    t.text_3,
                );
            }

            let icon_r = Rect::new(cell_x + 20.0, rr.y + 9.0, 18.0, 18.0);
            self.draw_process_icon(&row.exe_path, icon_r);

            let (primary_raw, secondary_exe) = row.display_name();
            let has_group_count = !is_pro && !item.is_group_child && row.child_count > 1;
            let primary = if has_group_count {
                format_text(
                    &mut self.fmt_buf,
                    format_args!("{primary_raw}  ({})", row.child_count),
                )
            } else {
                primary_raw
            };

            let label_x = icon_r.x + icon_r.w + 8.0;
            let label_w = (rr.x + 10.0 + name_w - label_x - 8.0).max(40.0);
            let primary_style = if selected {
                FontStyle::BodyMedium
            } else if item.is_group_child {
                FontStyle::Small
            } else {
                FontStyle::Body
            };
            let primary_color = if row.is_suspended {
                t.text_3
            } else if item.is_group_child {
                t.text_2
            } else {
                t.text_1
            };
            let cell_layout = if row.semantic_tag.is_empty() && secondary_exe.is_none() {
                NameCellLayout {
                    primary_rect_w: label_w,
                    tag_rect: None,
                    tag_text_rect: None,
                    secondary_rect: None,
                }
            } else {
                let mut primary_measured =
                    self.painter.measure_text_width(primary_raw, primary_style);
                if has_group_count {
                    self.label_buf.clear();
                    let _ = write!(self.label_buf, "  ({})", row.child_count);
                    primary_measured += self
                        .painter
                        .measure_text_width(&self.label_buf, primary_style);
                }
                let tag_measured = (!row.semantic_tag.is_empty()).then(|| {
                    self.painter
                        .measure_text_width(&row.semantic_tag, FontStyle::Small)
                });
                layout_name_cell_segments(
                    label_x,
                    label_w,
                    primary_measured,
                    tag_measured,
                    secondary_exe.is_some(),
                )
            };
            self.painter.draw_text(
                primary,
                Rect::new(label_x, rr.y, cell_layout.primary_rect_w, rr.h),
                primary_style,
                TextAlign::Left,
                primary_color,
            );
            if let Some((pill_x, pill_w)) = cell_layout.tag_rect {
                let pill_bg = if t.mode == ThemeMode::Dark {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.08,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.055,
                    }
                };
                self.painter.fill_rounded_rect(
                    Rect::new(pill_x.round(), (rr.y + 9.0).round(), pill_w.round(), 18.0),
                    4.0,
                    pill_bg,
                );
                if let Some((text_x, text_w)) = cell_layout.tag_text_rect {
                    self.painter.draw_text(
                        &row.semantic_tag,
                        Rect::new(text_x, rr.y, text_w, rr.h),
                        FontStyle::Small,
                        TextAlign::Left,
                        t.text_2,
                    );
                }
            }
            if let (Some(exe), Some((sec_x, sec_w))) = (secondary_exe, cell_layout.secondary_rect) {
                self.painter.draw_text(
                    exe,
                    Rect::new(sec_x, rr.y, sec_w, rr.h),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
            }

            let mut vx = rr.x + 10.0 + name_w;
            if is_pro {
                self.painter.draw_text(
                    format_text(&mut self.fmt_buf, format_args!("{}", row.pid)),
                    Rect::new(vx, rr.y, pid_w, rr.h),
                    FontStyle::Mono,
                    TextAlign::Center,
                    t.text_3,
                );
                vx += pid_w;
            }
            if self.show_col_status {
                if let Some(status_txt) = row.status_label() {
                    let pill_r = Rect::new(
                        (vx + 6.0).round(),
                        (rr.y + 8.0).round(),
                        (status_w - 12.0).max(20.0),
                        20.0,
                    );
                    let (bg, fg) = if row.is_hung {
                        (
                            D2D1_COLOR_F {
                                r: 0.86,
                                g: 0.15,
                                b: 0.15,
                                a: 0.12,
                            },
                            t.danger,
                        )
                    } else if row.is_efficiency_mode {
                        (
                            D2D1_COLOR_F {
                                r: 0.09,
                                g: 0.64,
                                b: 0.29,
                                a: 0.12,
                            },
                            if t.mode == ThemeMode::Dark {
                                D2D1_COLOR_F {
                                    r: 0.29,
                                    g: 0.87,
                                    b: 0.50,
                                    a: 1.0,
                                }
                            } else {
                                D2D1_COLOR_F {
                                    r: 0.08,
                                    g: 0.50,
                                    b: 0.24,
                                    a: 1.0,
                                }
                            },
                        )
                    } else {
                        (t.subtle, t.text_2)
                    };
                    self.painter.fill_rounded_rect(pill_r, 5.0, bg);
                    self.painter.draw_text(
                        status_txt,
                        pill_r,
                        FontStyle::Small,
                        TextAlign::Center,
                        fg,
                    );
                }
                vx += status_w;
            }
            self.painter.draw_text(
                format_text(&mut self.fmt_buf, format_args!("{:.1}%", row.cpu_percent)),
                Rect::new(vx, rr.y, cpu_w, rr.h),
                FontStyle::Mono,
                TextAlign::Center,
                if row.cpu_percent >= 5.0 {
                    t.text_1
                } else {
                    t.text_2
                },
            );
            vx += cpu_w;
            if self.show_col_gpu {
                let gpu_txt = if row.gpu_percent >= 0.1 {
                    format_text(&mut self.fmt_buf, format_args!("{:.1}%", row.gpu_percent))
                } else {
                    "—"
                };
                self.painter.draw_text(
                    gpu_txt,
                    Rect::new(vx, rr.y, gpu_w, rr.h),
                    FontStyle::Mono,
                    TextAlign::Center,
                    if row.gpu_percent >= 1.0 {
                        t.text_1
                    } else {
                        t.text_3
                    },
                );
                vx += gpu_w;
            }
            self.painter.draw_text(
                format_mem_into(&mut self.fmt_buf, row.memory_bytes),
                Rect::new(vx, rr.y, mem_w, rr.h),
                FontStyle::Mono,
                TextAlign::Center,
                t.text_2,
            );
            vx += mem_w;
            if self.show_col_disk {
                let dsk_txt = format_text(
                    &mut self.fmt_buf,
                    format_args!(
                        "{:.1} MB/s",
                        row.disk_bytes_per_sec as f64 / (1024.0 * 1024.0)
                    ),
                );
                self.painter.draw_text(
                    dsk_txt,
                    Rect::new(vx, rr.y, disk_w, rr.h),
                    FontStyle::Mono,
                    TextAlign::Center,
                    t.text_3,
                );
                vx += disk_w;
            }
            if self.show_col_net {
                let net_txt = if row.net_bps >= 1024 * 1024 {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!("{:.1} MB/s", row.net_bps as f64 / (1024.0 * 1024.0)),
                    )
                } else if row.net_bps >= 1024 {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!("{:.1} KB/s", row.net_bps as f64 / 1024.0),
                    )
                } else if row.net_bps > 0 {
                    format_text(&mut self.fmt_buf, format_args!("{} B/s", row.net_bps))
                } else {
                    "—"
                };
                self.painter.draw_text(
                    net_txt,
                    Rect::new(vx, rr.y, net_w, rr.h),
                    FontStyle::Mono,
                    TextAlign::Center,
                    if row.net_bps > 0 { t.text_1 } else { t.text_3 },
                );
                vx += net_w;
            }
            if self.show_col_threads {
                let th_txt = format_text(
                    &mut self.fmt_buf,
                    format_args!("{}/{}", row.threads, row.handles),
                );
                self.painter.draw_text(
                    th_txt,
                    Rect::new(vx, rr.y, thr_w, rr.h),
                    FontStyle::SmallMono,
                    TextAlign::Center,
                    t.text_3,
                );
                vx += thr_w;
            }
            if is_pro {
                let (port_txt, port_color) = if let Some(p) = row.primary_port {
                    (
                        format_text(&mut self.fmt_buf, format_args!(":{p}")),
                        t.text_1,
                    )
                } else {
                    ("—", t.text_3)
                };
                self.painter.draw_text(
                    port_txt,
                    Rect::new(vx, rr.y, port_w, rr.h),
                    FontStyle::Mono,
                    TextAlign::Center,
                    port_color,
                );
            }

            let dbl_action = if item.has_children {
                if state.tree_view {
                    DoubleClickAction::ToggleTreeNode(row.pid)
                } else {
                    DoubleClickAction::ToggleExpandGroup(row.pid)
                }
            } else {
                DoubleClickAction::OpenProInspector(row.pid)
            };
            self.dbl_regions.push(DoubleClickRegion {
                rect: rr,
                action: dbl_action,
            });
            let title_start = self.context_titles.len();
            let _ = write!(self.context_titles, "{} · PID {}", row.name, row.pid);
            self.rclick_regions.push(RClickRegion {
                rect: rr,
                title: title_start..self.context_titles.len(),
                target: ContextTarget::Process {
                    pid: row.pid,
                    has_children: item.has_children,
                    is_expanded: item.is_expanded,
                    is_suspended: row.is_suspended,
                    has_exe: !row.exe_path.is_empty(),
                    has_window: !row.window_title.is_empty(),
                },
            });
        }
        self.painter.pop_clip();
        self.clip_regions_since(hit_start, dbl_start, rclick_start, self.list_viewport);
    }

    fn draw_col_menu(&mut self, tree_view: bool) {
        let t = self.theme;
        let cols_r = self.col_menu_anchor;
        self.hit_regions.push(HitRegion {
            rect: Rect::new(0.0, 0.0, self.width, self.height),
            action: UiAction::ToggleColMenu,
        });
        let pop_w = 164.0;
        let pop_h = 200.0;
        let pop_x =
            (cols_r.x + cols_r.w - pop_w).clamp(12.0, (self.width - pop_w - 12.0).max(12.0));
        let pop_r = Rect::new(pop_x, cols_r.y + cols_r.h + 4.0, pop_w, pop_h);
        self.painter.draw_shadow_rounded_rect(pop_r, 9.0, 0.85);
        self.painter.fill_rounded_rect(pop_r, 9.0, t.surface);
        self.painter
            .stroke_rounded_rect(pop_r, 9.0, 1.0, t.border_strong);
        self.hit_regions.push(HitRegion {
            rect: pop_r,
            action: UiAction::None,
        });

        let tree_ir = Rect::new(pop_r.x + 6.0, pop_r.y + 6.0, pop_w - 12.0, 28.0);
        if tree_ir.contains(self.hover_pos.0, self.hover_pos.1) {
            self.painter.fill_rounded_rect(tree_ir, 6.0, t.hover);
        }
        self.painter.draw_text(
            if tree_view { "✓" } else { "" },
            Rect::new(tree_ir.x + 6.0, tree_ir.y, 16.0, tree_ir.h),
            FontStyle::Small,
            TextAlign::Center,
            t.accent,
        );
        self.painter.draw_text(
            "父子进程树",
            Rect::new(tree_ir.x + 24.0, tree_ir.y, tree_ir.w - 28.0, tree_ir.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_1,
        );
        self.hit_regions.push(HitRegion {
            rect: tree_ir,
            action: UiAction::ToggleTreeView,
        });

        let sep_y = (pop_r.y + 39.0).round() + 0.5;
        self.painter.draw_line(
            pop_r.x + 10.0,
            sep_y,
            pop_r.x + pop_w - 10.0,
            sep_y,
            1.0,
            t.border,
        );

        let col_items = [
            (0usize, "状态", self.show_col_status),
            (1, "GPU %", self.show_col_gpu),
            (2, "磁盘速率", self.show_col_disk),
            (3, "网络速率", self.show_col_net),
            (4, "线程 / 句柄", self.show_col_threads),
        ];
        for (idx, lbl, on) in col_items {
            let ir = Rect::new(
                pop_r.x + 6.0,
                pop_r.y + 44.0 + idx as f32 * 30.0,
                pop_w - 12.0,
                28.0,
            );
            let hov = ir.contains(self.hover_pos.0, self.hover_pos.1);
            if hov {
                self.painter.fill_rounded_rect(ir, 6.0, t.hover);
            }
            self.painter.draw_text(
                if on { "✓" } else { "" },
                Rect::new(ir.x + 6.0, ir.y, 16.0, ir.h),
                FontStyle::Small,
                TextAlign::Center,
                t.accent,
            );
            self.painter.draw_text(
                lbl,
                Rect::new(ir.x + 24.0, ir.y, ir.w - 28.0, ir.h),
                FontStyle::Small,
                TextAlign::Left,
                t.text_1,
            );
            self.hit_regions.push(HitRegion {
                rect: ir,
                action: UiAction::ToggleProcCol(idx),
            });
        }
    }

    fn draw_pro_drawer(&mut self, r: Rect, state: &AppState, items: &[ProcessListItem]) {
        let t = self.theme;
        self.drawer_panel_rect = r;
        self.painter.fill_rect(r, t.panel);
        let div_x = r.x.round() + 0.5;
        self.painter
            .draw_line(div_x, r.y, div_x, r.y + r.h, 1.0, t.border);

        let close_r = Rect::new(r.x + r.w - 14.0 - 24.0, r.y + 12.0, 24.0, 24.0);
        let close_hovered = !self.any_overlay_open()
            && !self.col_menu_open
            && close_r.contains(self.hover_pos.0, self.hover_pos.1);
        if close_hovered {
            self.painter.fill_rounded_rect(
                close_r,
                6.0,
                if self.mouse_down { t.selected } else { t.hover },
            );
        }
        self.painter.draw_text(
            "×",
            close_r,
            FontStyle::BodyMedium,
            TextAlign::Center,
            if close_hovered { t.text_1 } else { t.text_3 },
        );
        self.hit_regions.push(HitRegion {
            rect: close_r,
            action: UiAction::CloseDrawer,
        });

        let key = (state.view_rev, state.selected_pid);
        if self.selected_row_key != Some(key) {
            self.selected_row_index = state.selected_pid.and_then(|pid| {
                items
                    .iter()
                    .position(|i| i.category_header.is_none() && i.row.pid == pid)
            });
            self.selected_row_key = Some(key);
        }
        let selected_row = self
            .selected_row_index
            .and_then(|i| items.get(i))
            .map(|i| &i.row);

        let Some(row) = selected_row else {
            self.painter.draw_text(
                "请在左侧选择一个可见进程",
                r,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
            return;
        };

        let top_h = 108.0;
        let px = r.x + 16.0;
        let pw = r.w - 32.0;

        let icon_r = Rect::new(px, r.y + 15.0, 18.0, 18.0);
        self.draw_process_icon(&row.exe_path, icon_r);

        let arch = if row.arch.is_empty() {
            "x64"
        } else {
            &row.arch
        };
        let integrity = if row.integrity.is_empty() {
            "—"
        } else {
            &row.integrity
        };

        self.painter.draw_text(
            &row.name,
            Rect::new(
                icon_r.x + 26.0,
                r.y + 12.0,
                (close_r.x - icon_r.x - 32.0).max(60.0),
                24.0,
            ),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );

        let trust_badge = self
            .selected_trust
            .as_ref()
            .filter(|(pid, _)| *pid == row.pid)
            .map(|(_, tr)| match &tr.status {
                SignatureStatus::Verified => {
                    if tr.path_anomaly.is_some() {
                        "路径异常"
                    } else {
                        "已签名"
                    }
                }
                SignatureStatus::Unsigned => "未签名",
                SignatureStatus::Invalid(_) => "签名无效",
                SignatureStatus::Unknown => "未知",
            })
            .unwrap_or("校验中");

        let badge2_r = Rect::new(px + pw - 38.0, r.y + 37.0, 38.0, 18.0);
        let badge1_r = Rect::new(badge2_r.x - 40.0, r.y + 37.0, 36.0, 18.0);
        self.draw_mini_badge(badge1_r, arch);
        self.draw_mini_badge(badge2_r, integrity);

        let sub_text = format_text(
            &mut self.fmt_buf,
            format_args!(
                "PID {} · PPID {} · {} · {}",
                row.pid,
                row.ppid,
                if row.is_suspended {
                    "已挂起"
                } else {
                    "运行中"
                },
                trust_badge
            ),
        );
        self.painter.draw_text(
            sub_text,
            Rect::new(px, r.y + 38.0, (badge1_r.x - px - 6.0).max(80.0), 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_3,
        );

        let q1 = Rect::new(px, r.y + 64.0, 62.0, 26.0);
        let q2 = Rect::new(px + 68.0, r.y + 64.0, 74.0, 26.0);
        let q3 = Rect::new(px + pw - 86.0, r.y + 64.0, 86.0, 26.0);
        self.draw_outline_btn(
            q1,
            if row.is_suspended { "恢复" } else { "挂起" },
            row.is_suspended,
            false,
            UiAction::ToggleSuspendSelected,
        );
        self.draw_outline_btn(q2, "打开目录", false, false, UiAction::OpenSelectedLocation);
        self.draw_outline_btn(q3, "结束进程树", false, true, UiAction::EndTreeSelected);

        let tabs_y = (r.y + top_h).round() + 0.5;
        self.painter
            .draw_line(r.x, tabs_y, r.x + r.w, tabs_y, 1.0, t.border);

        let tabs_h = 34.0;
        let tabs = [
            (DrawerTab::Overview, "概览"),
            (DrawerTab::Modules, "模块"),
            (DrawerTab::ThreadsHandles, "线程 & 句柄"),
        ];
        let tab_w = (r.w - 24.0) / 3.0;
        for (i, (dt, lbl)) in tabs.into_iter().enumerate() {
            let tr = Rect::new(r.x + 12.0 + i as f32 * tab_w, tabs_y, tab_w, tabs_h);
            let active = state.drawer_tab == dt;
            self.painter.draw_text(
                lbl,
                tr,
                FontStyle::Small,
                TextAlign::Center,
                if active { t.text_1 } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: tr,
                action: UiAction::SetDrawerTab(dt),
            });
        }
        // Sliding drawer tab indicator
        let ind_x = r.x + 12.0 + self.dtab_indicator_x * tab_w + 6.0;
        let ind_y = (tabs_y + tabs_h - 1.5).round();
        self.painter
            .draw_line(ind_x, ind_y, ind_x + tab_w - 12.0, ind_y, 2.0, t.ink);

        let body_y = (tabs_y + tabs_h).round() + 0.5;
        self.painter
            .draw_line(r.x, body_y, r.x + r.w, body_y, 1.0, t.border);

        let body_r = Rect::new(
            px,
            body_y + 12.0,
            (r.w - 22.0).max(100.0),
            (r.y + r.h - body_y - 16.0).max(1.0),
        );
        if self.detail_loading {
            self.painter.draw_text(
                "正在读取进程信息…",
                body_r,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
            return;
        }
        match state.drawer_tab {
            DrawerTab::Overview => self.draw_drawer_overview(body_r, row),
            DrawerTab::Modules => self.draw_drawer_modules(body_r),
            DrawerTab::ThreadsHandles => self.draw_drawer_threads_and_handles(body_r, row),
        }
    }

    fn draw_drawer_scrollbar(&self, list_r: Rect, content_h: f32) {
        if list_r.h <= 0.0 || content_h <= list_r.h + 1.0 {
            return;
        }
        let t = self.theme;
        let max_scroll = (content_h - list_r.h).max(1.0);
        let offset = self.drawer_scroll_offset.clamp(0.0, max_scroll);
        let ratio = (list_r.h / content_h).clamp(0.08, 1.0);
        let thumb_h = (list_r.h * ratio).max(24.0);
        let track_h = (list_r.h - thumb_h).max(1.0);
        let thumb_y = list_r.y + (offset / max_scroll) * track_h;
        let thumb = Rect::new(list_r.x + list_r.w - 5.0, thumb_y, 4.0, thumb_h);
        let mut color = t.border_strong;
        color.a = 0.6;
        self.painter.fill_rounded_rect(thumb, 2.0, color);
    }

    fn draw_drawer_overview(&mut self, r: Rect, row: &ProcessRow) {
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let t = self.theme;
        let time_key = (row.create_time, now_unix_secs());
        if self.process_time_key != Some(time_key) {
            self.process_time_text = format!(
                "{} · {}",
                format_filetime_local(row.create_time),
                format_process_uptime(row.create_time)
            );
            self.process_time_key = Some(time_key);
        }
        let cores = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .map(|d| d.system_affinity_mask.count_ones().min(16) as usize)
            .unwrap_or(8);
        let core_rows = cores.div_ceil(4);
        let cw = (r.w - 16.0).max(80.0);
        let content_h = 434.0 + core_rows as f32 * 30.0 + 16.0;
        self.drawer_viewport = r;
        self.drawer_content_h = content_h;
        self.clamp_drawer_scroll(r.h, content_h);

        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(r);

        let mut y = r.y - self.drawer_scroll_offset;
        let mut buf = std::mem::take(&mut self.fmt_buf);

        let c3_w = cw / 3.0;
        let user_str = if row.user.is_empty() {
            "—"
        } else {
            &row.user
        };
        self.draw_kv(Rect::new(r.x, y, c3_w, 34.0), "用户", user_str, false);
        self.draw_kv(
            Rect::new(r.x + c3_w, y, c3_w, 34.0),
            "会话",
            format_text(&mut buf, format_args!("Session {}", row.session_id)),
            true,
        );
        let ppid_r = Rect::new(r.x + c3_w * 2.0, y, c3_w, 34.0);
        self.draw_kv(
            ppid_r,
            "父进程",
            format_text(&mut buf, format_args!("PID {} ↗", row.ppid)),
            true,
        );
        self.hit_regions.push(HitRegion {
            rect: ppid_r,
            action: UiAction::JumpToPpid(row.ppid),
        });
        y += 46.0;
        self.painter.draw_line(
            r.x,
            y.round() + 0.5,
            r.x + cw,
            y.round() + 0.5,
            1.0,
            t.border,
        );
        y += 12.0;

        let c2_w = cw * 0.5;
        label_buf.clear();
        write_mem(&mut label_buf, row.memory_bytes);
        label_buf.push_str(" / ");
        write_mem(&mut label_buf, row.commit_bytes);
        self.draw_kv(
            Rect::new(r.x, y, c2_w, 34.0),
            "私有工作集 / 提交",
            &label_buf,
            true,
        );
        self.draw_kv(
            Rect::new(r.x + c2_w, y, c2_w, 34.0),
            "CPU 内核 / 用户态",
            format_text(
                &mut buf,
                format_args!("{:.1}% / {:.1}%", row.kernel_percent, row.user_percent),
            ),
            true,
        );
        y += 44.0;
        self.draw_kv(
            Rect::new(r.x, y, c2_w, 34.0),
            "累计磁盘读 / 写",
            format_text(
                &mut buf,
                format_args!(
                    "{:.0} / {:.0} MB",
                    row.read_total_bytes as f64 / (1024.0 * 1024.0),
                    row.write_total_bytes as f64 / (1024.0 * 1024.0)
                ),
            ),
            true,
        );
        self.draw_kv(
            Rect::new(r.x + c2_w, y, c2_w, 34.0),
            "线程 / 句柄",
            format_text(&mut buf, format_args!("{} / {}", row.threads, row.handles)),
            true,
        );
        y += 44.0;
        let trust_str = self
            .selected_trust
            .as_ref()
            .filter(|(pid, _)| *pid == row.pid)
            .map(|(_, tr)| match tr.status {
                SignatureStatus::Verified => "已签名 (可信)",
                SignatureStatus::Unsigned => "未签名",
                SignatureStatus::Invalid(_) => "签名异常",
                SignatureStatus::Unknown => "未知",
            })
            .unwrap_or("检测中...");
        self.draw_kv(
            Rect::new(r.x, y, c2_w, 34.0),
            "启动时间 / 已运行",
            &self.process_time_text,
            true,
        );
        self.draw_kv(
            Rect::new(r.x + c2_w, y, c2_w, 34.0),
            "架构 / 数字签名",
            format_text(
                &mut buf,
                format_args!(
                    "{} · {}",
                    if row.arch.is_empty() {
                        "—"
                    } else {
                        &row.arch
                    },
                    trust_str
                ),
            ),
            false,
        );
        self.fmt_buf = buf;
        y += 46.0;
        self.painter.draw_line(
            r.x,
            y.round() + 0.5,
            r.x + cw,
            y.round() + 0.5,
            1.0,
            t.border,
        );
        y += 14.0;

        self.painter.draw_text(
            "命令行",
            Rect::new(r.x, y, 100.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let open_r = Rect::new(r.x + cw - 94.0, y, 52.0, 16.0);
        let copy_r = Rect::new(r.x + cw - 34.0, y, 34.0, 16.0);
        self.painter.draw_text(
            "打开目录",
            open_r,
            FontStyle::Small,
            TextAlign::Right,
            t.text_2,
        );
        self.painter
            .draw_text("复制", copy_r, FontStyle::Small, TextAlign::Right, t.text_2);
        self.hit_regions.push(HitRegion {
            rect: open_r,
            action: UiAction::OpenSelectedLocation,
        });
        self.hit_regions.push(HitRegion {
            rect: copy_r,
            action: UiAction::CopyCommandLine,
        });
        y += 22.0;

        let cmd_r = Rect::new(r.x, y, cw, 56.0);
        self.painter.fill_rounded_rect(cmd_r, 7.0, t.subtle);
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
                    "—"
                }
            })
            .unwrap_or(if row.exe_path.is_empty() {
                "—"
            } else {
                &row.exe_path
            });
        self.painter.draw_text(
            cmd_text,
            Rect::new(cmd_r.x + 8.0, cmd_r.y + 6.0, cmd_r.w - 16.0, cmd_r.h - 12.0),
            FontStyle::SmallMonoWrap,
            TextAlign::Left,
            t.text_2,
        );
        y += 68.0;

        let cur_prio = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .map(|d| d.priority_class);
        let prio_label = match cur_prio {
            Some(PriorityClass::Idle) => "低",
            Some(PriorityClass::BelowNormal) => "低于正常",
            Some(PriorityClass::Normal) => "正常",
            Some(PriorityClass::AboveNormal) => "高于正常",
            Some(PriorityClass::High) => "高",
            Some(PriorityClass::Realtime) => "实时",
            None => "—",
        };
        self.painter.draw_text(
            "进程优先级",
            Rect::new(r.x, y, 120.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            prio_label,
            Rect::new(r.x + cw - 80.0, y, 80.0, 16.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_2,
        );
        y += 22.0;

        let p_seg = Rect::new(r.x, y, cw, 26.0);
        self.painter.fill_rounded_rect(p_seg, 7.0, t.track);
        let prios = [
            (PriorityClass::Idle, "低"),
            (PriorityClass::BelowNormal, "低于正常"),
            (PriorityClass::Normal, "正常"),
            (PriorityClass::AboveNormal, "高于正常"),
            (PriorityClass::High, "高"),
        ];
        let pw = (cw - 4.0) / 5.0;
        for (i, (pc, lbl)) in prios.into_iter().enumerate() {
            let pr = Rect::new(p_seg.x + 2.0 + i as f32 * pw, p_seg.y + 2.0, pw, 22.0);
            let active = cur_prio == Some(pc);
            if active {
                self.painter.fill_rounded_rect(pr, 5.0, t.surface);
            }
            self.painter.draw_text(
                lbl,
                pr,
                FontStyle::Small,
                TextAlign::Center,
                if active { t.text_1 } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: pr,
                action: UiAction::SetPrioritySelected(pc),
            });
        }
        y += 40.0;

        self.painter.draw_text(
            "核心亲和性",
            Rect::new(r.x, y, 100.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let preset_btns = [
            (AffinityPreset::All, "全选", 34.0),
            (AffinityPreset::PCores, "前4核", 42.0),
            (AffinityPreset::ECores, "后4核", 42.0),
        ];
        let mut px_right = r.x + cw;
        for (preset, lbl, w) in preset_btns.into_iter().rev() {
            px_right -= w;
            let br = Rect::new(px_right, y, w, 16.0);
            self.painter
                .draw_text(lbl, br, FontStyle::Small, TextAlign::Right, t.text_2);
            self.hit_regions.push(HitRegion {
                rect: br,
                action: UiAction::SetAffinityPreset(preset),
            });
            px_right -= 6.0;
        }
        y += 22.0;

        let mask = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .map(|d| d.affinity_mask)
            .unwrap_or(0);
        let cores = self
            .selected_detail
            .as_ref()
            .filter(|d| d.pid == row.pid)
            .map(|d| d.system_affinity_mask.count_ones().min(16) as usize)
            .unwrap_or(8);
        let cell_w = (cw - 15.0) / 4.0;
        for c in 0..cores {
            let col = c % 4;
            let row_i = c / 4;
            let cy = y + row_i as f32 * 30.0;
            if cy + 25.0 < r.y || cy > r.y + r.h {
                continue;
            }
            let cr = Rect::new(r.x + col as f32 * (cell_w + 5.0), cy, cell_w, 25.0);
            let on = (mask & (1usize << c)) != 0;
            self.painter
                .fill_rounded_rect(cr, 5.0, if on { t.ink } else { t.subtle });
            self.painter.draw_text(
                format_text(&mut label_buf, format_args!("C{c}")),
                cr,
                FontStyle::SmallMono,
                TextAlign::Center,
                if on { t.ink_inv } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: cr,
                action: UiAction::ToggleCoreAffinity(c),
            });
        }
        self.painter.pop_clip();
        self.clip_regions_since(hit_start, dbl_start, rclick_start, r);
        self.draw_drawer_scrollbar(r, content_h);
        self.label_buf = label_buf;
    }

    fn draw_drawer_threads_and_handles(&mut self, r: Rect, row: &ProcessRow) {
        let t = self.theme;
        let cw = (r.w - 16.0).max(80.0);
        let thread_hdr_h = 22.0;
        let thread_stride = 42.0;
        let handle_hdr_h = 26.0;
        let handle_stride = 34.0;
        let threads_len = self.selected_threads.len();
        let handles_len = self.selected_handles.len();

        let threads_block_h = if threads_len == 0 {
            28.0
        } else {
            threads_len as f32 * thread_stride
        };
        let handles_block_h = if handles_len == 0 {
            28.0
        } else {
            handles_len as f32 * handle_stride
        };
        let content_h =
            thread_hdr_h + threads_block_h + 10.0 + handle_hdr_h + handles_block_h + 6.0;
        self.drawer_viewport = r;
        self.drawer_content_h = content_h;
        let max_scroll = (content_h - r.h).max(0.0);
        if self.drawer_scroll_offset > max_scroll {
            self.drawer_scroll_offset = max_scroll;
            self.drawer_scroll_target = max_scroll;
        }

        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(r);

        let mut y = (r.y - self.drawer_scroll_offset).round();
        if y + 16.0 >= r.y && y <= r.y + r.h {
            self.painter.draw_text(
                format_text(&mut self.fmt_buf, format_args!("线程 ({})", row.threads)),
                Rect::new(r.x, y, 160.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                "TID · 状态 · 控制",
                Rect::new(r.x + cw - 130.0, y, 130.0, 16.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_3,
            );
        }
        y += thread_hdr_h;

        if threads_len == 0 {
            if y + 24.0 >= r.y && y <= r.y + r.h {
                self.painter.draw_text(
                    "无可用线程信息或无权限访问",
                    Rect::new(r.x, y, cw, 24.0),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
            }
            y += 28.0;
        } else {
            let mut idx = 0usize;
            while idx < threads_len {
                let ry = y + idx as f32 * thread_stride;
                if ry + 38.0 >= r.y && ry <= r.y + r.h {
                    let th = &self.selected_threads[idx];
                    let mr = Rect::new(r.x, ry, cw, 38.0);
                    self.painter.fill_rounded_rect(mr, 7.0, t.subtle);
                    let st = match th.state {
                        ThreadState::Running => "Running",
                        ThreadState::Ready => "Ready",
                        ThreadState::Waiting => "Waiting",
                        ThreadState::Standby => "Standby",
                        ThreadState::Terminated => "Terminated",
                        ThreadState::Transition => "Transition",
                        ThreadState::Initialized => "Init",
                        ThreadState::Unknown => "Unknown",
                    };
                    let btn_w = 42.0;
                    let text_w = (mr.w - btn_w - 72.0).max(60.0);
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("TID {} · {}", th.tid, st)),
                        Rect::new(mr.x + 9.0, mr.y + 3.0, text_w, 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_1,
                    );
                    let cpu_ms = (th.kernel_time_100ns + th.user_time_100ns) / 10_000;
                    self.painter.draw_text(
                        format_text(
                            &mut self.fmt_buf,
                            format_args!("P{} · {cpu_ms}ms · {}", th.priority, th.wait_reason),
                        ),
                        Rect::new(mr.x + 9.0, mr.y + 19.0, text_w, 15.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_3,
                    );
                    let is_suspended = th.wait_reason == "Suspended";
                    let btn_r = Rect::new(mr.x + mr.w - btn_w - 8.0, mr.y + 8.0, btn_w, 22.0);
                    let (btn_lbl, btn_act) = if is_suspended {
                        ("恢复", UiAction::ResumeThread(th.tid))
                    } else {
                        ("暂停", UiAction::SuspendThread(th.tid))
                    };
                    self.draw_outline_btn(btn_r, btn_lbl, false, false, btn_act);
                }
                idx += 1;
            }
            y += threads_len as f32 * thread_stride;
        }

        y += 10.0;
        if y + 18.0 >= r.y && y <= r.y + r.h {
            self.painter.draw_text(
                format_text(
                    &mut self.fmt_buf,
                    format_args!("文件句柄 & 端口 ({})", handles_len),
                ),
                Rect::new(r.x, y + 4.0, cw, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
        }
        y += handle_hdr_h;

        if handles_len == 0 {
            if y + 24.0 >= r.y && y <= r.y + r.h {
                self.painter.draw_text(
                    "无可用文件句柄或无权限访问",
                    Rect::new(r.x, y, cw, 24.0),
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
            }
        } else {
            for (idx, h) in self.selected_handles.iter().enumerate() {
                let ry = y + idx as f32 * handle_stride;
                if ry + 30.0 < r.y || ry > r.y + r.h {
                    continue;
                }
                let mr = Rect::new(r.x, ry, cw, 30.0);
                self.painter.fill_rounded_rect(mr, 7.0, t.subtle);
                let badge_r = Rect::new(mr.x + 8.0, mr.y + 5.0, 52.0, 20.0);
                self.draw_mini_badge(badge_r, &h.kind);
                self.painter.draw_text(
                    &h.target,
                    Rect::new(badge_r.x + 58.0, mr.y, (mr.w - 74.0).max(40.0), mr.h),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    t.text_2,
                );
            }
        }

        self.painter.pop_clip();
        self.clip_regions_since(hit_start, dbl_start, rclick_start, r);
        self.draw_drawer_scrollbar(r, content_h);
    }

    fn draw_drawer_modules(&mut self, r: Rect) {
        let t = self.theme;
        let cw = (r.w - 16.0).max(80.0);
        self.painter.draw_text(
            format_text(
                &mut self.fmt_buf,
                format_args!("已加载模块 ({})", self.selected_modules.len()),
            ),
            Rect::new(r.x, r.y, 160.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            "基址 · 大小",
            Rect::new(r.x + cw - 120.0, r.y, 120.0, 16.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_3,
        );
        let list_r = Rect::new(r.x, r.y + 24.0, r.w, (r.h - 24.0).max(1.0));
        if self.selected_modules.is_empty() {
            self.painter.draw_text(
                "无权限读取模块列表或进程已退出",
                Rect::new(list_r.x, list_r.y + 16.0, cw, 24.0),
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
            return;
        }
        let stride = 34.0;
        let content_h = self.selected_modules.len() as f32 * stride + 4.0;
        self.drawer_viewport = list_r;
        self.drawer_content_h = content_h;
        let max_scroll = (content_h - list_r.h).max(0.0);
        if self.drawer_scroll_offset > max_scroll {
            self.drawer_scroll_offset = max_scroll;
            self.drawer_scroll_target = max_scroll;
        }
        let first_idx = (self.drawer_scroll_offset / stride).floor().max(0.0) as usize;
        let visible_cnt = ((list_r.h / stride).ceil() as usize) + 2;

        self.painter.push_clip(list_r);
        for (idx, m) in self
            .selected_modules
            .iter()
            .enumerate()
            .skip(first_idx)
            .take(visible_cnt)
        {
            let ry = (list_r.y + idx as f32 * stride - self.drawer_scroll_offset).round();
            if ry + 30.0 < list_r.y || ry > list_r.y + list_r.h {
                continue;
            }
            let mr = Rect::new(list_r.x, ry, cw, 30.0);
            self.painter.fill_rounded_rect(mr, 7.0, t.subtle);
            let meta_w = 132.0;
            self.painter.draw_text(
                &m.name,
                Rect::new(mr.x + 9.0, mr.y, (mr.w - meta_w - 18.0).max(60.0), mr.h),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_1,
            );
            self.fmt_buf.clear();
            let _ = write!(self.fmt_buf, "0x{:X} · ", m.base_addr);
            write_mem(&mut self.fmt_buf, u64::from(m.size_bytes));
            self.painter.draw_text(
                &self.fmt_buf,
                Rect::new(mr.x + mr.w - meta_w - 8.0, mr.y, meta_w, mr.h),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_3,
            );
        }
        self.painter.pop_clip();
        self.draw_drawer_scrollbar(list_r, content_h);
    }

    fn draw_performance_tab(&mut self, r: Rect, state: &AppState) {
        let t = self.theme;
        let left_w = 204.0;
        let left_r = Rect::new(r.x, r.y, left_w, r.h);
        let right_r = Rect::new(r.x + left_w, r.y, (r.w - left_w).max(200.0), r.h);

        let div_x = (left_r.x + left_r.w).round() - 0.5;
        self.painter
            .draw_line(div_x, left_r.y, div_x, left_r.y + left_r.h, 1.0, t.border);

        let text_key = (
            state.view_rev,
            self.active_metric,
            self.history_window_7d,
            self.history_points.len(),
            self.sample_interval_ms,
        );
        let text_changed = self.perf_text_key != Some(text_key);
        if text_changed {
            let (cpu_v, cpu_sub, mem_v, mem_sub, dsk_v, net_v, net_sub, gpu_v, gpu_sub) =
                if let Some(snap) = &state.latest {
                    let s = &snap.summary;
                    let mem_pct = if s.memory_total_bytes == 0 {
                        0.0
                    } else {
                        s.memory_used_bytes as f64 / s.memory_total_bytes as f64 * 100.0
                    };
                    let gpu_v = if s.telemetry_pending {
                        "待采样".to_owned()
                    } else if s.gpu_name.is_empty() {
                        "—".to_owned()
                    } else {
                        format!("{:.0}%", s.gpu_utilization_percent)
                    };
                    let gpu_sub = if s.telemetry_pending {
                        "初始化中".to_owned()
                    } else if s.gpu_name.is_empty() {
                        "无独立 GPU".to_owned()
                    } else {
                        s.gpu_name.clone()
                    };
                    (
                        format!("{:.0}%", s.total_cpu_percent),
                        format!(
                            "{:.2} GHz · {} 核",
                            s.cpu_mhz as f64 / 1000.0,
                            s.logical_cpus
                        ),
                        format!("{mem_pct:.0}%"),
                        format!(
                            "{:.1} / {:.1} GB",
                            s.memory_used_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                            s.memory_total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
                        ),
                        format!(
                            "{:.1} MB/s",
                            s.disk_total_bytes_per_sec as f64 / (1024.0 * 1024.0)
                        ),
                        format!(
                            "{:.1} MB/s",
                            state
                                .active_net_history()
                                .map_or(0.0, |h| h.rx.latest() + h.tx.latest())
                        ),
                        if let Some(adapter) = state.active_net_adapter() {
                            adapter.name.clone()
                        } else if state.selected_net_adapter.is_some() {
                            "所选网卡已断开".to_owned()
                        } else {
                            "全部活动网卡".to_owned()
                        },
                        gpu_v,
                        gpu_sub,
                    )
                } else {
                    (
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                        "—".to_owned(),
                    )
                };

            let hist_sub = if self.history_points.is_empty() {
                "每 60s 记录".to_owned()
            } else {
                format!("{} 条记录", self.history_points.len())
            };
            self.perf_cards = Some([
                (PerfMetric::Cpu, "CPU", cpu_v, cpu_sub),
                (PerfMetric::Memory, "内存", mem_v, mem_sub),
                (PerfMetric::Disk, "磁盘", dsk_v, "进程总 I/O".to_owned()),
                (PerfMetric::Network, "网络", net_v, net_sub),
                (PerfMetric::Gpu, "GPU", gpu_v, gpu_sub),
                (
                    PerfMetric::History,
                    "历史记录",
                    if self.history_window_7d {
                        "7 天".to_owned()
                    } else {
                        "24 小时".to_owned()
                    },
                    hist_sub,
                ),
            ]);
        }
        let Some(cards) = self.perf_cards.take() else {
            return;
        };
        let mut spark_buf = [0.0f32; 60];
        self.painter.draw_text(
            "硬件资源",
            Rect::new(left_r.x + 16.0, left_r.y + 10.0, left_w - 32.0, 14.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let mut cy = left_r.y + 28.0;
        for (metric, title, val, sub) in &cards {
            if *metric == PerfMetric::History {
                let sep_y = (cy + 2.0).round() + 0.5;
                self.painter.draw_line(
                    left_r.x + 16.0,
                    sep_y,
                    left_r.x + left_w - 16.0,
                    sep_y,
                    1.0,
                    t.border,
                );
                self.painter.draw_text(
                    "历史记录",
                    Rect::new(left_r.x + 16.0, cy + 8.0, left_w - 32.0, 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                cy += 26.0;
            }
            let card_h = if *metric == PerfMetric::History {
                50.0
            } else {
                64.0
            };
            let cr = Rect::new(left_r.x + 12.0, cy, left_w - 24.0, card_h);
            let active = self.active_metric == *metric;
            let hovered = !self.run_modal_open
                && !self.context_menu.open
                && cr.contains(self.hover_pos.0, self.hover_pos.1);
            let mkind = match metric {
                PerfMetric::Cpu => MetricKind::Cpu,
                PerfMetric::Memory => MetricKind::Memory,
                PerfMetric::Disk => MetricKind::Disk,
                PerfMetric::Network => MetricKind::Network,
                PerfMetric::Gpu => MetricKind::Gpu,
                PerfMetric::History => MetricKind::History,
            };
            let metric_col = t.metric_color(mkind);
            if active {
                let soft_a = if t.mode == ThemeMode::Dark {
                    0.20
                } else {
                    0.13
                };
                self.painter
                    .fill_rounded_rect(cr, 9.0, fade_color(metric_col, soft_a));
                self.painter
                    .stroke_rounded_rect(cr, 9.0, 1.5, fade_color(metric_col, 0.55));
                self.painter.fill_circle(
                    cr.x + 12.0,
                    cr.y + 16.0,
                    6.0,
                    fade_color(metric_col, 0.22),
                );
                self.painter
                    .fill_circle(cr.x + 12.0, cr.y + 16.0, 3.5, metric_col);
            } else {
                self.painter
                    .fill_rounded_rect(cr, 9.0, if hovered { t.hover } else { t.panel });
                self.painter.stroke_rounded_rect(cr, 9.0, 1.0, t.border);
                self.painter
                    .fill_circle(cr.x + 12.0, cr.y + 16.0, 2.8, t.text_3);
            }
            self.painter.draw_text(
                title,
                Rect::new(cr.x + 21.0, cr.y + 6.0, 62.0, 20.0),
                if active {
                    FontStyle::BodyMedium
                } else {
                    FontStyle::Body
                },
                TextAlign::Left,
                if active { metric_col } else { t.text_2 },
            );
            self.painter.draw_text(
                val,
                Rect::new(cr.x + 76.0, cr.y + 6.0, cr.w - 88.0, 20.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                if active { metric_col } else { t.text_2 },
            );
            self.painter.draw_text(
                sub,
                Rect::new(cr.x + 12.0, cr.y + 26.0, cr.w - 24.0, 15.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            if *metric != PerfMetric::History {
                let (vals, max_v) = match metric {
                    PerfMetric::Cpu => (state.cpu_history.copy_values(&mut spark_buf), 100.0),
                    PerfMetric::Memory => (state.mem_history.copy_values(&mut spark_buf), 100.0),
                    PerfMetric::Disk => (state.disk_history.copy_values(&mut spark_buf), 50.0),
                    PerfMetric::Network => {
                        let values = if let Some(history) = state.active_net_history() {
                            let mut tx = [0.0; 60];
                            let len = history.rx.copy_values(&mut spark_buf).len();
                            for (rx, tx) in
                                spark_buf.iter_mut().zip(history.tx.copy_values(&mut tx))
                            {
                                *rx += tx;
                            }
                            &spark_buf[..len]
                        } else {
                            &[][..]
                        };
                        let peak = values.iter().copied().fold(0.0_f32, f32::max);
                        (values, network_chart_max(peak))
                    }
                    PerfMetric::Gpu => (state.gpu_history.copy_values(&mut spark_buf), 100.0),
                    PerfMetric::History => (&[][..], 100.0),
                };
                let tail = if vals.len() > 20 {
                    &vals[vals.len() - 20..]
                } else {
                    vals
                };
                self.painter.draw_sparkline(
                    Rect::new(cr.x + 12.0, cr.y + 45.0, cr.w - 24.0, 13.0),
                    tail,
                    max_v,
                    1.4,
                    t.metric_color(mkind),
                );
            }
            self.hit_regions.push(HitRegion {
                rect: cr,
                action: UiAction::SelectMetric(*metric),
            });
            cy += card_h + 6.0;
        }

        self.perf_cards = Some(cards);
        let px = right_r.x + 26.0;
        let pw = (right_r.w - 52.0).max(120.0);
        if self.active_metric == PerfMetric::History {
            self.perf_text_key = Some(text_key);
            self.draw_history_panel(right_r, px, pw);
            return;
        }
        if text_changed {
            let mut series_buf = [0.0; 60];
            let (title, big_val, _, max_val, stats) = match self.active_metric {
                PerfMetric::Cpu => {
                    let vals = state.cpu_history.copy_values(&mut series_buf);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let title = s
                        .map(|x| format!("CPU · {}", x.cpu_name))
                        .unwrap_or_else(|| "CPU".to_owned());
                    let big = s
                        .map(|x| format!("{:.1}%", x.total_cpu_percent))
                        .unwrap_or_else(|| "—".to_owned());
                    let stats = if let Some(x) = s {
                        [
                            ("基准频率", format!("{:.2} GHz", x.cpu_mhz as f64 / 1000.0)),
                            (
                                "进程 / 线程",
                                format!("{} / {}", x.process_count, x.thread_count),
                            ),
                            ("句柄总数", format!("{}", x.handle_count)),
                            ("运行时间", format_uptime(x.uptime_secs)),
                        ]
                    } else {
                        [
                            ("基准频率", "—".into()),
                            ("进程 / 线程", "—".into()),
                            ("句柄总数", "—".into()),
                            ("运行时间", "—".into()),
                        ]
                    };
                    (title, big, vals, 100.0, stats)
                }
                PerfMetric::Memory => {
                    let vals = state.mem_history.copy_values(&mut series_buf);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let title = s
                        .map(|x| {
                            format!(
                                "内存 · {:.1} GB",
                                x.memory_total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
                            )
                        })
                        .unwrap_or_else(|| "内存".to_owned());
                    let big = format!("{:.1}%", state.mem_history.latest());
                    let stats = if let Some(x) = s {
                        [
                            ("使用中", format_mem(x.memory_used_bytes)),
                            (
                                "可用内存",
                                format_mem(
                                    x.memory_total_bytes.saturating_sub(x.memory_used_bytes),
                                ),
                            ),
                            (
                                "已提交",
                                format!(
                                    "{} / {}",
                                    format_mem(x.memory_committed_bytes),
                                    format_mem(x.memory_commit_limit_bytes)
                                ),
                            ),
                            ("占用率", format!("{:.1}%", state.mem_history.latest())),
                        ]
                    } else {
                        [
                            ("使用中", "—".into()),
                            ("可用内存", "—".into()),
                            ("已提交", "—".into()),
                            ("占用率", "—".into()),
                        ]
                    };
                    (title, big, vals, 100.0, stats)
                }
                PerfMetric::Disk => {
                    let vals = state.active_disk_history().copy_values(&mut series_buf);
                    let peak = vals.iter().copied().fold(1.0_f32, f32::max);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let active_disk = s.and_then(|x| state.active_disk(x));
                    let big = format!("{:.1} MB/s", state.active_disk_history().latest());
                    let title = if let Some(d) = active_disk {
                        format!("磁盘 · {}", d.instance)
                    } else if let Some(x) = s
                        && x.disks.len() == 1
                    {
                        format!("磁盘 · {}", x.disks[0].instance)
                    } else {
                        "磁盘 · 系统总吞吐".to_owned()
                    };
                    let stats = if let Some(d) = active_disk {
                        let read_mb = d.read_bytes_per_sec as f64 / (1024.0 * 1024.0);
                        let write_mb = d.write_bytes_per_sec as f64 / (1024.0 * 1024.0);
                        [
                            ("活动时间", format!("{:.1}%", d.active_percent)),
                            ("读取", format!("{read_mb:.1} MB/s")),
                            ("写入", format!("{write_mb:.1} MB/s")),
                            ("总吞吐", format!("{:.1} MB/s", read_mb + write_mb)),
                        ]
                    } else if let Some(x) = s {
                        let (read_sum, write_sum) = x.disks.iter().fold((0u64, 0u64), |acc, d| {
                            (
                                acc.0.saturating_add(d.read_bytes_per_sec),
                                acc.1.saturating_add(d.write_bytes_per_sec),
                            )
                        });
                        let read_str = if x.disks.is_empty() {
                            "—".to_owned()
                        } else {
                            format!("{:.1} MB/s", read_sum as f64 / (1024.0 * 1024.0))
                        };
                        let write_str = if x.disks.is_empty() {
                            "—".to_owned()
                        } else {
                            format!("{:.1} MB/s", write_sum as f64 / (1024.0 * 1024.0))
                        };
                        [
                            (
                                "活动时间",
                                if x.telemetry_pending {
                                    "待采样".to_owned()
                                } else {
                                    format!("{:.1}%", x.disk_active_percent)
                                },
                            ),
                            ("读取", read_str),
                            ("写入", write_str),
                            ("总吞吐", big.clone()),
                        ]
                    } else {
                        [
                            ("活动时间", "—".into()),
                            ("读取", "—".into()),
                            ("写入", "—".into()),
                            ("总吞吐", "—".into()),
                        ]
                    };
                    (title, big, vals, (peak * 1.2).max(4.0), stats)
                }
                PerfMetric::Network => {
                    let history = state.active_net_history();
                    let vals = history.map_or(&[][..], |h| h.rx.copy_values(&mut series_buf));
                    let mut tx_buf = [0.0; 60];
                    let tx = history.map_or(&[][..], |h| h.tx.copy_values(&mut tx_buf));
                    let peak = vals.iter().chain(tx).copied().fold(0.0_f32, f32::max);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let adapter = state.active_net_adapter();
                    let title = if let Some(a) = adapter {
                        format!("网络 · {}", a.name)
                    } else if state.selected_net_adapter.is_some() {
                        "网络 · 所选网卡已断开".to_owned()
                    } else {
                        "网络 · 全部网卡".to_owned()
                    };
                    let rx_latest = history.map_or(0.0, |h| h.rx.latest());
                    let tx_latest = history.map_or(0.0, |h| h.tx.latest());
                    let big = format!("{:.1} MB/s", rx_latest + tx_latest);
                    let stats = if let Some(x) = s {
                        let fourth = if state.selected_net_adapter.is_some() {
                            (
                                "链路速率",
                                format_link_speed(adapter.map_or(0, |a| a.link_speed_bps)),
                            )
                        } else {
                            ("活动网卡", format!("{} 个", x.net_adapters.len()))
                        };
                        [
                            ("接收", format!("{rx_latest:.2} MB/s")),
                            ("发送", format!("{tx_latest:.2} MB/s")),
                            ("60s 峰值", format!("{peak:.2} MB/s")),
                            fourth,
                        ]
                    } else {
                        [
                            ("接收", "—".into()),
                            ("发送", "—".into()),
                            ("60s 峰值", "—".into()),
                            ("活动网卡", "—".into()),
                        ]
                    };
                    (title, big, vals, network_chart_max(peak), stats)
                }
                PerfMetric::Gpu => {
                    let vals = state.active_gpu_history().copy_values(&mut series_buf);
                    let s = state.latest.as_ref().map(|x| &x.summary);
                    let active_gpu = s.and_then(|x| state.active_gpu(x));
                    let title = if let Some(g) = active_gpu {
                        format!("GPU · {}", g.name)
                    } else if let Some(x) = s
                        && !x.gpu_name.is_empty()
                    {
                        format!("GPU · {}", x.gpu_name)
                    } else {
                        "GPU · 未检测到独立适配器".to_owned()
                    };
                    let big = if s.is_some_and(|x| x.telemetry_pending) {
                        "待采样".to_owned()
                    } else if let Some(g) = active_gpu {
                        format!("{:.1}%", g.utilization_percent)
                    } else if let Some(x) = s
                        && !x.gpu_name.is_empty()
                    {
                        format!("{:.1}%", x.gpu_utilization_percent)
                    } else {
                        "—".to_owned()
                    };
                    let stats = if let Some(g) = active_gpu {
                        let vram_str = if g.vram_total_bytes > 0 {
                            format!(
                                "{} / {}",
                                format_mem(g.vram_used_bytes),
                                format_mem(g.vram_total_bytes)
                            )
                        } else {
                            format_mem(g.vram_used_bytes)
                        };
                        let shared_str = format_mem(g.shared_vram_used_bytes);
                        let nvml_str = match (g.temp_celsius, g.power_watts) {
                            (Some(temp), Some(w)) => format!("{temp}°C · {w:.0}W"),
                            (Some(temp), None) => format!("{temp}°C"),
                            (None, Some(w)) => format!("{w:.0}W"),
                            (None, None) => "—".to_owned(),
                        };
                        let engine_peak = g
                            .engine_3d
                            .max(g.engine_copy)
                            .max(g.engine_video_encode)
                            .max(g.engine_video_decode);
                        [
                            ("专用显存", vram_str),
                            ("共享显存", shared_str),
                            ("温度 / 功耗", nvml_str),
                            ("当前引擎峰值", format!("{engine_peak:.1}%")),
                        ]
                    } else if let Some(x) = s {
                        let vram_str = if x.gpu_vram_total_bytes > 0 {
                            format!(
                                "{} / {}",
                                format_mem(x.gpu_vram_used_bytes),
                                format_mem(x.gpu_vram_total_bytes)
                            )
                        } else {
                            "—".to_owned()
                        };
                        [
                            ("专用显存", vram_str),
                            ("共享显存", format_mem(x.gpu_shared_vram_used_bytes)),
                            ("温度 / 功耗", "—".to_owned()),
                            ("当前引擎峰值", big.clone()),
                        ]
                    } else {
                        [
                            ("专用显存", "—".into()),
                            ("共享显存", "—".into()),
                            ("温度 / 功耗", "—".into()),
                            ("当前引擎峰值", "—".into()),
                        ]
                    };
                    (title, big, vals, 100.0, stats)
                }
                PerfMetric::History => unreachable!(),
            };

            self.perf_text = Some((title, big_val, max_val, stats));
            self.perf_text_key = Some(text_key);
        }
        let Some((title, big_val, max_val, stats)) = self.perf_text.take() else {
            return;
        };
        let mut series_buf = [0.0; 60];
        let series = match self.active_metric {
            PerfMetric::Cpu => state.cpu_history.copy_values(&mut series_buf),
            PerfMetric::Memory => state.mem_history.copy_values(&mut series_buf),
            PerfMetric::Disk => state.active_disk_history().copy_values(&mut series_buf),
            PerfMetric::Network => state
                .active_net_history()
                .map_or(&[][..], |h| h.rx.copy_values(&mut series_buf)),
            _ => state.active_gpu_history().copy_values(&mut series_buf),
        };
        if self.active_metric == PerfMetric::Cpu {
            let s = state.latest.as_ref().map(|x| &x.summary);
            let logical_cpus = s
                .map(|x| x.logical_cpus as usize)
                .filter(|&n| n > 0)
                .unwrap_or_else(|| s.map_or(0, |x| x.per_core_cpu.len()));
            if text_changed {
                self.cpu_labels.0 = if logical_cpus > 0 {
                    format!("逻辑核心 ({logical_cpus})")
                } else {
                    "逻辑核心".to_owned()
                };
            }
            let seg1_w = 58.0;
            let seg2_w = if logical_cpus >= 100 {
                114.0
            } else if logical_cpus > 0 {
                104.0
            } else {
                78.0
            };
            let track_w = seg1_w + seg2_w + 8.0;
            let seg_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
            let track_r = Rect::new((px + pw - track_w).round(), seg_y, track_w, 28.0);

            self.painter.draw_text(
                "CPU",
                Rect::new(px, right_r.y + 20.0, 44.0, 26.0),
                FontStyle::Brand,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                &big_val,
                Rect::new(
                    px + 48.0,
                    right_r.y + 18.0,
                    (pw - track_w - 60.0).max(80.0),
                    28.0,
                ),
                FontStyle::KpiValue,
                TextAlign::Left,
                t.text_1,
            );
            if text_changed {
                self.cpu_labels.1 = s
                    .map(|x| {
                        if logical_cpus > 0 {
                            format!("{} · {} 逻辑核心", x.cpu_name, logical_cpus)
                        } else {
                            x.cpu_name.clone()
                        }
                    })
                    .unwrap_or_else(|| "正在采集处理器信息...".to_owned());
            }
            self.painter.draw_text(
                &self.cpu_labels.1,
                Rect::new(px, right_r.y + 48.0, (pw - track_w - 16.0).max(120.0), 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );

            let cpu_labels = std::mem::take(&mut self.cpu_labels);
            self.draw_segmented_two(
                track_r,
                seg1_w,
                "总览",
                &cpu_labels.0,
                !self.cpu_grid_mode,
                self.cpu_seg_x,
                UiAction::SetCpuGrid(false),
                UiAction::SetCpuGrid(true),
            );
            self.cpu_labels = cpu_labels;
        } else if self.active_metric == PerfMetric::Memory {
            let btn_w = 84.0;
            let track_w = 96.0;
            let controls_w = track_w + 8.0 + btn_w;
            let ctrl_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
            let track_r = Rect::new((px + pw - controls_w).round(), ctrl_y, track_w, 28.0);
            let clean_r = Rect::new(track_r.x + track_w + 8.0, ctrl_y, btn_w, 28.0);

            self.painter.draw_text(
                &title,
                Rect::new(px, right_r.y + 20.0, 140.0, 24.0),
                FontStyle::Brand,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                &big_val,
                Rect::new(
                    px + 144.0,
                    right_r.y + 18.0,
                    (pw - controls_w - 156.0).max(80.0),
                    28.0,
                ),
                FontStyle::KpiValue,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                "最近 60 秒 · 温和模式仅释放工作集与低优先级备用页",
                Rect::new(
                    px,
                    right_r.y + 48.0,
                    (pw - controls_w - 16.0).max(120.0),
                    16.0,
                ),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );

            self.draw_segmented_two(
                track_r,
                44.0,
                "温和",
                "深度",
                !self.mem_clean_deep,
                self.mem_seg_x,
                UiAction::SetMemoryCleanMode(false),
                UiAction::SetMemoryCleanMode(true),
            );
            self.draw_outline_btn(
                clean_r,
                "清理内存",
                false,
                false,
                UiAction::CleanSystemMemory,
            );
        } else if self.active_metric == PerfMetric::Network {
            let btn_w = 84.0;
            let ctrl_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
            let dns_r = Rect::new((px + pw - btn_w).round(), ctrl_y, btn_w, 28.0);
            self.painter.draw_text(
                &title,
                Rect::new(px, right_r.y + 22.0, (pw - btn_w - 154.0).max(120.0), 22.0),
                FontStyle::Brand,
                TextAlign::Left,
                t.text_1,
            );
            let net_sub = if state.selected_net_adapter.is_some() {
                "最近 60 秒 · 单网卡视图"
            } else {
                "最近 60 秒 · 全部活动网卡"
            };
            self.painter.draw_text(
                net_sub,
                Rect::new(px, right_r.y + 44.0, (pw - btn_w - 154.0).max(120.0), 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                &big_val,
                Rect::new(dns_r.x - 142.0, ctrl_y, 128.0, 28.0),
                FontStyle::KpiValue,
                TextAlign::Right,
                t.text_1,
            );
            self.draw_outline_btn(dns_r, "刷新 DNS", false, false, UiAction::FlushDnsCache);
        } else {
            let gpu_count = if self.active_metric == PerfMetric::Gpu {
                state
                    .latest
                    .as_ref()
                    .map(|x| x.summary.gpus.len())
                    .unwrap_or(0)
            } else {
                0
            };
            let disk_count = if self.active_metric == PerfMetric::Disk {
                state
                    .latest
                    .as_ref()
                    .map(|x| x.summary.disks.len())
                    .unwrap_or(0)
            } else {
                0
            };

            if gpu_count > 1 {
                let gpus = &state.latest.as_ref().unwrap().summary.gpus;
                let shown = gpus.len().min(4);
                let seg_w = 56.0;
                let track_w = shown as f32 * seg_w + 4.0;
                let track_r = Rect::new(
                    (px + pw - track_w).round(),
                    (right_r.y + 20.0).round(),
                    track_w,
                    28.0,
                );
                let big_w = 82.0;
                let title_w = (pw - track_w - big_w - 20.0).max(80.0);
                self.painter.draw_text(
                    &title,
                    Rect::new(px, right_r.y + 22.0, title_w, 22.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "最近 60 秒 · 每秒刷新",
                    Rect::new(px, right_r.y + 44.0, title_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                self.painter.draw_text(
                    &big_val,
                    Rect::new(track_r.x - big_w - 10.0, right_r.y + 20.0, big_w, 28.0),
                    FontStyle::KpiValue,
                    TextAlign::Right,
                    t.text_1,
                );
                self.painter.fill_rounded_rect(track_r, 8.0, t.subtle);
                self.painter
                    .stroke_rounded_rect(track_r, 8.0, 1.0, t.border);
                let active_luid = state
                    .selected_gpu_luid
                    .or_else(|| gpus.first().map(|g| g.luid));
                for (idx, gpu) in gpus.iter().take(shown).enumerate() {
                    let sr = Rect::new(
                        track_r.x + 2.0 + idx as f32 * seg_w,
                        track_r.y + 2.0,
                        seg_w,
                        track_r.h - 4.0,
                    );
                    let active = Some(gpu.luid) == active_luid;
                    if active {
                        self.painter.fill_rounded_rect(sr, 6.0, t.panel);
                        self.painter.stroke_rounded_rect(sr, 6.0, 1.0, t.border);
                    }
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("GPU {idx}")),
                        sr,
                        FontStyle::Small,
                        TextAlign::Center,
                        if active { t.text_1 } else { t.text_3 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: sr,
                        action: UiAction::SelectGpu(Some(gpu.luid)),
                    });
                }
            } else if disk_count > 1 {
                let disks = &state.latest.as_ref().unwrap().summary.disks;
                let shown = disks.len().min(3);
                let all_w = 64.0;
                let seg_w = 54.0;
                let track_w = all_w + shown as f32 * seg_w + 4.0;
                let track_r = Rect::new(
                    (px + pw - track_w).round(),
                    (right_r.y + 20.0).round(),
                    track_w,
                    28.0,
                );
                let big_w = 96.0;
                let title_w = (pw - track_w - big_w - 20.0).max(80.0);
                self.painter.draw_text(
                    &title,
                    Rect::new(px, right_r.y + 22.0, title_w, 22.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "最近 60 秒 · 每秒刷新",
                    Rect::new(px, right_r.y + 44.0, title_w, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                self.painter.draw_text(
                    &big_val,
                    Rect::new(track_r.x - big_w - 10.0, right_r.y + 20.0, big_w, 28.0),
                    FontStyle::KpiValue,
                    TextAlign::Right,
                    t.text_1,
                );
                self.painter.fill_rounded_rect(track_r, 8.0, t.subtle);
                self.painter
                    .stroke_rounded_rect(track_r, 8.0, 1.0, t.border);
                let all_r = Rect::new(track_r.x + 2.0, track_r.y + 2.0, all_w, track_r.h - 4.0);
                let all_active = state.selected_disk_instance.is_none();
                if all_active {
                    self.painter.fill_rounded_rect(all_r, 6.0, t.panel);
                    self.painter.stroke_rounded_rect(all_r, 6.0, 1.0, t.border);
                }
                self.painter.draw_text(
                    "全部磁盘",
                    all_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    if all_active { t.text_1 } else { t.text_3 },
                );
                self.hit_regions.push(HitRegion {
                    rect: all_r,
                    action: UiAction::SelectDisk(None),
                });
                for (idx, disk) in disks.iter().take(shown).enumerate() {
                    let sr = Rect::new(
                        all_r.x + all_w + idx as f32 * seg_w,
                        track_r.y + 2.0,
                        seg_w,
                        track_r.h - 4.0,
                    );
                    let active =
                        state.selected_disk_instance.as_deref() == Some(disk.instance.as_str());
                    if active {
                        self.painter.fill_rounded_rect(sr, 6.0, t.panel);
                        self.painter.stroke_rounded_rect(sr, 6.0, 1.0, t.border);
                    }
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("磁盘 {idx}")),
                        sr,
                        FontStyle::Small,
                        TextAlign::Center,
                        if active { t.text_1 } else { t.text_3 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: sr,
                        action: UiAction::SelectDisk(Some(idx)),
                    });
                }
            } else {
                self.painter.draw_text(
                    &title,
                    Rect::new(px, right_r.y + 22.0, pw - 150.0, 22.0),
                    FontStyle::Brand,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    "最近 60 秒 · 每秒刷新",
                    Rect::new(px, right_r.y + 44.0, pw - 150.0, 16.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                self.painter.draw_text(
                    &big_val,
                    Rect::new(px + pw - 134.0, right_r.y + 22.0, 134.0, 28.0),
                    FontStyle::KpiValue,
                    TextAlign::Right,
                    t.text_1,
                );
            }
        }

        let chart_y = if self.active_metric == PerfMetric::Memory {
            let comp_r = Rect::new(px, right_r.y + 74.0, pw, 40.0);
            self.painter.fill_rounded_rect(comp_r, 9.0, t.panel);
            self.painter.stroke_rounded_rect(comp_r, 9.0, 1.0, t.border);
            let (total_b, used_b, cache_b) = if self.memory_overview.phys_total_bytes > 0 {
                (
                    self.memory_overview.phys_total_bytes,
                    self.memory_overview.phys_used_bytes,
                    self.memory_overview.system_cache_bytes,
                )
            } else if let Some(s) = state.latest.as_ref() {
                (s.summary.memory_total_bytes, s.summary.memory_used_bytes, 0)
            } else {
                (0, 0, 0)
            };
            let avail_b = total_b.saturating_sub(used_b);
            self.painter.draw_text(
                "内存组成",
                Rect::new(comp_r.x + 12.0, comp_r.y + 5.0, 72.0, 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_2,
            );
            let used_gb = used_b as f64 / (1024.0 * 1024.0 * 1024.0);
            let cache_gb = cache_b as f64 / (1024.0 * 1024.0 * 1024.0);
            let avail_gb = avail_b as f64 / (1024.0 * 1024.0 * 1024.0);
            let legend = if total_b > 0 {
                if cache_b > 0 {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!(
                            "使用中 {used_gb:.1}G · 缓存 {cache_gb:.1}G · 可用 {avail_gb:.1}G"
                        ),
                    )
                } else {
                    format_text(
                        &mut self.fmt_buf,
                        format_args!("使用中 {used_gb:.1}G · 可用 {avail_gb:.1}G"),
                    )
                }
            } else {
                "—"
            };
            self.painter.draw_text(
                legend,
                Rect::new(
                    comp_r.x + 88.0,
                    comp_r.y + 5.0,
                    (comp_r.w - 100.0).max(40.0),
                    16.0,
                ),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_3,
            );
            let bar_r = Rect::new(
                comp_r.x + 12.0,
                comp_r.y + 26.0,
                (comp_r.w - 24.0).max(12.0),
                6.0,
            );
            self.painter.fill_rounded_rect(bar_r, 3.0, t.track);
            if total_b > 0 {
                let mem_col = t.metric_color(MetricKind::Memory);
                let used_ratio = (used_b as f32 / total_b as f32).clamp(0.0, 1.0);
                let cache_ratio = (cache_b as f32 / total_b as f32).clamp(0.0, 1.0 - used_ratio);
                self.mem_comp_targets = [used_ratio, cache_ratio];
                let anim_used = self.anim_mem_comp[0].clamp(0.0, 1.0);
                let anim_cache = self.anim_mem_comp[1].clamp(0.0, 1.0 - anim_used);
                let used_w = (bar_r.w * anim_used).round();
                let cache_w = (bar_r.w * anim_cache).round();
                if used_w > 0.0 {
                    self.painter.fill_rounded_rect(
                        Rect::new(bar_r.x, bar_r.y, used_w, bar_r.h),
                        3.0,
                        mem_col,
                    );
                }
                if cache_w > 1.0 {
                    let cache_col = D2D1_COLOR_F {
                        r: mem_col.r,
                        g: mem_col.g,
                        b: mem_col.b,
                        a: 0.42,
                    };
                    self.painter.fill_rounded_rect(
                        Rect::new(
                            bar_r.x + used_w + 1.0,
                            bar_r.y,
                            (cache_w - 1.0).max(1.0),
                            bar_r.h,
                        ),
                        2.0,
                        cache_col,
                    );
                }
            }
            right_r.y + 124.0
        } else {
            right_r.y + 78.0
        };

        let gpu_layout = (self.active_metric == PerfMetric::Gpu)
            .then(|| layout_gpu_perf_regions(right_r, px, pw));
        let chart_h = if let Some(gl) = gpu_layout {
            gl.chart_r.h
        } else if self.active_metric == PerfMetric::Memory {
            (right_r.h - 124.0 - 98.0).clamp(160.0, 320.0)
        } else if self.active_metric == PerfMetric::Network {
            (right_r.h - 78.0 - 210.0).clamp(110.0, 240.0)
        } else {
            (right_r.h - 78.0 - 96.0).clamp(180.0, 340.0)
        };
        let chart_r = Rect::new(px, chart_y, pw, chart_h);
        self.painter.fill_rounded_rect(chart_r, 12.0, t.panel);
        self.painter
            .stroke_rounded_rect(chart_r, 12.0, 1.0, t.border);

        if self.active_metric == PerfMetric::Cpu && self.cpu_grid_mode {
            let cores = state
                .latest
                .as_ref()
                .map(|s| s.summary.per_core_cpu.as_slice())
                .unwrap_or(&[]);
            if cores.is_empty() {
                self.painter.draw_text(
                    "等待第二次采样以计算每核占用...",
                    chart_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
            } else {
                let cols = if cores.len() <= 4 {
                    2
                } else if cores.len() <= 16 {
                    4
                } else if cores.len() <= 32 && pw < 720.0 {
                    6
                } else {
                    8
                };
                let rows_cnt = cores.len().div_ceil(cols).max(1);
                let pad = 12.0;
                let gap = 8.0;
                let cell_w =
                    ((chart_r.w - pad * 2.0 - gap * (cols - 1) as f32) / cols as f32).floor();
                let avail_h = chart_r.h - pad * 2.0 - gap * (rows_cnt - 1) as f32;
                let cell_h = (avail_h / rows_cnt as f32).clamp(46.0, 74.0).floor();
                let grid_h = pad * 2.0 + rows_cnt as f32 * cell_h + (rows_cnt - 1) as f32 * gap;
                self.list_viewport = chart_r;
                self.list_content_h = grid_h;
                self.clamp_list_scroll(chart_r.h, grid_h);

                self.painter.push_clip(chart_r);
                let first = (self.scroll_offset / (cell_h + gap)).floor().max(0.0) as usize * cols;
                let count = ((chart_r.h / (cell_h + gap)).ceil() as usize + 2) * cols;
                for (idx, &pct) in cores.iter().enumerate().skip(first).take(count) {
                    let c = idx % cols;
                    let rr = idx / cols;
                    let cr = Rect::new(
                        (chart_r.x + pad + c as f32 * (cell_w + gap)).round(),
                        (chart_r.y + pad + rr as f32 * (cell_h + gap) - self.scroll_offset).round(),
                        cell_w,
                        cell_h,
                    );
                    if cr.y + cr.h < chart_r.y || cr.y > chart_r.y + chart_r.h {
                        continue;
                    }
                    self.painter.fill_rounded_rect(cr, 6.0, t.subtle);
                    self.painter.stroke_rounded_rect(cr, 6.0, 1.0, t.border);
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("CPU {idx}")),
                        Rect::new(cr.x + 8.0, cr.y + 6.0, (cr.w * 0.54).max(36.0), 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Left,
                        t.text_3,
                    );
                    self.painter.draw_text(
                        format_text(&mut self.fmt_buf, format_args!("{pct:.0}%")),
                        Rect::new(
                            cr.x + cr.w * 0.45,
                            cr.y + 6.0,
                            (cr.w * 0.55 - 8.0).max(28.0),
                            16.0,
                        ),
                        FontStyle::SmallMono,
                        TextAlign::Right,
                        t.text_1,
                    );
                    let bar_w = (cr.w - 16.0).max(8.0);
                    let bar_y = (cr.y + cr.h - 12.0).round();
                    self.painter.fill_rounded_rect(
                        Rect::new(cr.x + 8.0, bar_y, bar_w, 4.0),
                        2.0,
                        t.track,
                    );
                    let fill_w = (bar_w * (pct / 100.0).clamp(0.0, 1.0)).max(if pct > 0.5 {
                        2.0
                    } else {
                        0.0
                    });
                    if fill_w > 0.0 {
                        self.painter.fill_rounded_rect(
                            Rect::new(cr.x + 8.0, bar_y, fill_w, 4.0),
                            2.0,
                            t.metric_color(MetricKind::Cpu),
                        );
                    }
                }
                self.painter.pop_clip();
            }
        } else {
            let mkind = match self.active_metric {
                PerfMetric::Cpu => MetricKind::Cpu,
                PerfMetric::Memory => MetricKind::Memory,
                PerfMetric::Disk => MetricKind::Disk,
                PerfMetric::Network => MetricKind::Network,
                PerfMetric::Gpu => MetricKind::Gpu,
                PerfMetric::History => MetricKind::History,
            };
            let stroke_col = t.metric_color(mkind);
            let mut area_fill = stroke_col;
            area_fill.a = if t.mode == ThemeMode::Dark {
                0.15
            } else {
                0.11
            };
            let is_network = self.active_metric == PerfMetric::Network;
            let legend_h = if is_network { 20.0 } else { 0.0 };
            let plot_r = Rect::new(
                chart_r.x + 12.0,
                chart_r.y + 10.0 + legend_h,
                chart_r.w - 24.0,
                chart_r.h - 20.0 - legend_h,
            );
            self.painter.draw_area_chart(
                0,
                state
                    .view_rev
                    .wrapping_mul(8)
                    .wrapping_add(self.active_metric as u64),
                plot_r,
                series,
                max_val,
                ChartColors {
                    stroke: stroke_col,
                    fill: area_fill,
                    grid: t.border,
                },
            );
            if is_network {
                let mut tx_buf = [0.0; 60];
                let tx = state
                    .active_net_history()
                    .map_or(&[][..], |h| h.tx.copy_values(&mut tx_buf));
                self.painter.draw_area_chart(
                    1,
                    state
                        .view_rev
                        .wrapping_mul(8)
                        .wrapping_add(PerfMetric::Network as u64),
                    plot_r,
                    tx,
                    max_val,
                    ChartColors {
                        stroke: t.text_2,
                        fill: fade_color(t.text_2, 0.0),
                        grid: fade_color(t.border, 0.0),
                    },
                );
                for (index, (label, color)) in [("接收", stroke_col), ("发送", t.text_2)]
                    .into_iter()
                    .enumerate()
                {
                    let x = chart_r.x + 14.0 + index as f32 * 72.0;
                    let y = chart_r.y + 14.0;
                    self.painter
                        .draw_line(x, y + 4.0, x + 16.0, y + 4.0, 1.6, color);
                    self.painter.draw_text(
                        label,
                        Rect::new(x + 22.0, y - 4.0, 40.0, 16.0),
                        FontStyle::Small,
                        TextAlign::Left,
                        t.text_2,
                    );
                }
                self.painter.draw_text(
                    format_text(&mut self.fmt_buf, format_args!("{max_val:.2} MB/s")),
                    Rect::new(chart_r.x + chart_r.w - 124.0, chart_r.y + 10.0, 110.0, 16.0),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    t.text_3,
                );
            } else if let Some(&last_v) = series.last() {
                let mv = max_val.max(1.0);
                let py = plot_r.y + plot_r.h - (last_v.clamp(0.0, mv) / mv) * plot_r.h;
                let px_end = plot_r.x + plot_r.w;
                self.painter
                    .fill_circle(px_end, py, 10.0, fade_color(stroke_col, 0.22));
                self.painter.fill_circle(px_end, py, 2.8, stroke_col);
            }
        }

        let stats_y = if let Some(gl) = gpu_layout {
            let active_gpu = state
                .latest
                .as_ref()
                .and_then(|s| state.active_gpu(&s.summary));
            let engines = [
                ("3D", active_gpu.map_or(0.0, |g| g.engine_3d)),
                ("Copy", active_gpu.map_or(0.0, |g| g.engine_copy)),
                (
                    "视频编码",
                    active_gpu.map_or(0.0, |g| g.engine_video_encode),
                ),
                (
                    "视频解码",
                    active_gpu.map_or(0.0, |g| g.engine_video_decode),
                ),
            ];
            let eng_col = t.metric_color(MetricKind::Gpu);
            let ew = ((pw - 30.0) / 4.0).max(40.0);
            for (i, (label, pct)) in engines.iter().enumerate() {
                let er = Rect::new(
                    px + i as f32 * (ew + 10.0),
                    gl.engines_r.y,
                    ew,
                    gl.engines_r.h,
                );
                self.painter.fill_rounded_rect(er, 8.0, t.panel);
                self.painter.stroke_rounded_rect(er, 8.0, 1.0, t.border);
                self.painter.draw_text(
                    label,
                    Rect::new(er.x + 10.0, er.y + 6.0, (er.w * 0.6).max(36.0), 14.0),
                    FontStyle::Small,
                    TextAlign::Left,
                    t.text_3,
                );
                self.painter.draw_text(
                    format_text(&mut self.fmt_buf, format_args!("{pct:.0}%")),
                    Rect::new(
                        er.x + er.w * 0.5,
                        er.y + 6.0,
                        (er.w * 0.5 - 10.0).max(24.0),
                        14.0,
                    ),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    t.text_1,
                );
                let bar_r = Rect::new(er.x + 10.0, er.y + er.h - 11.0, (er.w - 20.0).max(8.0), 5.0);
                self.painter.fill_rounded_rect(bar_r, 2.5, t.track);
                let fill_w = (bar_r.w * (pct / 100.0).clamp(0.0, 1.0)).max(if *pct > 0.5 {
                    2.0
                } else {
                    0.0
                });
                if fill_w > 0.0 {
                    self.painter.fill_rounded_rect(
                        Rect::new(bar_r.x, bar_r.y, fill_w, bar_r.h),
                        2.5,
                        eng_col,
                    );
                }
            }
            gl.stats_y
        } else {
            chart_r.y + chart_r.h + 14.0
        };
        let stat_h = if self.active_metric == PerfMetric::Memory {
            64.0
        } else {
            58.0
        };
        let sw = ((pw - 30.0) / 4.0).max(40.0);
        for (i, (k, v)) in stats.iter().enumerate() {
            let sx = px + i as f32 * (sw + 10.0);
            let tile = Rect::new(sx, stats_y, sw, stat_h);
            self.painter.fill_rounded_rect(tile, 9.0, t.panel);
            self.painter.stroke_rounded_rect(tile, 9.0, 1.0, t.border);
            self.painter.draw_text(
                k,
                Rect::new(sx + 12.0, stats_y + 10.0, sw - 24.0, 14.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                v,
                Rect::new(sx + 12.0, stats_y + 28.0, sw - 24.0, 20.0),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_1,
            );
        }

        if self.active_metric == PerfMetric::Network {
            let panel_y = stats_y + stat_h + 14.0;
            let panel_h = (right_r.y + right_r.h - panel_y - 12.0).max(96.0);
            #[cfg(test)]
            {
                self.net_stats_bottom_y = stats_y + stat_h;
                self.net_adapter_panel_y = panel_y;
            }
            let panel_r = Rect::new(px, panel_y, pw, panel_h);
            self.painter.fill_rounded_rect(panel_r, 10.0, t.panel);
            self.painter
                .stroke_rounded_rect(panel_r, 10.0, 1.0, t.border);

            self.painter.draw_text(
                "网络适配器",
                Rect::new(panel_r.x + 14.0, panel_r.y + 10.0, 88.0, 18.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                "点击切换单张网卡或查看全部",
                Rect::new(
                    panel_r.x + 104.0,
                    panel_r.y + 10.0,
                    (panel_r.w - 216.0).max(40.0),
                    18.0,
                ),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            let all_r = Rect::new(panel_r.x + panel_r.w - 98.0, panel_r.y + 8.0, 84.0, 26.0);
            self.draw_outline_btn(
                all_r,
                "全部网卡",
                state.selected_net_adapter.is_none(),
                false,
                UiAction::SelectNetAdapter(None),
            );

            let list_r = Rect::new(
                panel_r.x + 10.0,
                panel_r.y + 40.0,
                (panel_r.w - 20.0).max(120.0),
                (panel_r.h - 48.0).max(40.0),
            );
            let adapters = state
                .latest
                .as_ref()
                .map(|s| s.summary.net_adapters.as_slice())
                .unwrap_or(&[]);
            if adapters.is_empty() {
                self.painter.draw_text(
                    "未检测到活动网络适配器",
                    list_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_3,
                );
            } else {
                let row_h = 30.0;
                let gap = 4.0;
                let content_h = adapters.len() as f32 * (row_h + gap) - gap;
                self.list_viewport = list_r;
                self.list_content_h = content_h;
                self.clamp_list_scroll(list_r.h, content_h);
                self.painter.push_clip(list_r);
                let overlay_open = self.any_overlay_open();
                for (idx, adapter) in adapters.iter().enumerate() {
                    let ry = (list_r.y + idx as f32 * (row_h + gap) - self.scroll_offset).round();
                    let rr = Rect::new(list_r.x, ry, list_r.w, row_h);
                    if rr.y + rr.h < list_r.y || rr.y > list_r.y + list_r.h {
                        continue;
                    }
                    let selected = state.selected_net_adapter == Some(adapter.luid);
                    let hovered = !overlay_open && rr.contains(self.hover_pos.0, self.hover_pos.1);
                    if selected {
                        self.painter.fill_rounded_rect(rr, 7.0, t.nav_active);
                        self.painter
                            .stroke_rounded_rect(rr, 7.0, 1.0, t.border_strong);
                    } else if hovered {
                        self.painter.fill_rounded_rect(rr, 7.0, t.hover);
                    } else {
                        self.painter.fill_rounded_rect(rr, 7.0, t.subtle);
                    }

                    let dot_r = Rect::new(rr.x + 10.0, rr.y + (row_h - 8.0) * 0.5, 8.0, 8.0);
                    if selected {
                        self.painter.fill_rounded_rect(dot_r, 4.0, t.accent);
                    } else {
                        self.painter
                            .stroke_rounded_rect(dot_r, 4.0, 1.0, t.border_strong);
                    }

                    let rates_w = 184.0;
                    let link_w = if rr.w > 520.0 { 72.0 } else { 0.0 };
                    let kind_w = 34.0;
                    let badge_w = if adapter.is_default_egress { 64.0 } else { 0.0 };
                    let left_avail =
                        (rr.w - 28.0 - rates_w - link_w - kind_w - badge_w - 16.0).max(40.0);
                    let show_desc = left_avail > 240.0
                        && !adapter.description.is_empty()
                        && adapter.description != adapter.name;
                    let name_w = if show_desc {
                        (left_avail * 0.42).clamp(90.0, 160.0)
                    } else {
                        left_avail
                    };
                    self.painter.draw_text(
                        &adapter.name,
                        Rect::new(rr.x + 26.0, rr.y + 6.0, name_w, 18.0),
                        if selected {
                            FontStyle::BodyMedium
                        } else {
                            FontStyle::Body
                        },
                        TextAlign::Left,
                        t.text_1,
                    );
                    self.painter.draw_text(
                        if adapter.is_hardware {
                            "物理"
                        } else {
                            "虚拟"
                        },
                        Rect::new(rr.x + 26.0 + name_w + 6.0, rr.y + 7.0, kind_w, 16.0),
                        FontStyle::Small,
                        TextAlign::Left,
                        t.text_3,
                    );
                    if show_desc {
                        let desc_x = rr.x + 26.0 + name_w + 6.0 + kind_w + 4.0;
                        let desc_w =
                            (rr.w - rates_w - link_w - badge_w - (desc_x - rr.x) - 10.0).max(40.0);
                        self.painter.draw_text(
                            &adapter.description,
                            Rect::new(desc_x, rr.y + 7.0, desc_w, 16.0),
                            FontStyle::Small,
                            TextAlign::Left,
                            t.text_3,
                        );
                    }
                    if adapter.is_default_egress {
                        let badge = Rect::new(
                            rr.x + rr.w - rates_w - link_w - badge_w - 12.0,
                            rr.y + 6.0,
                            58.0,
                            18.0,
                        );
                        self.painter.fill_rounded_rect(badge, 4.0, t.track);
                        self.painter.draw_text(
                            "默认出口",
                            badge,
                            FontStyle::Small,
                            TextAlign::Center,
                            t.text_2,
                        );
                    }
                    if link_w > 0.0 {
                        let link_x = rr.x + rr.w - rates_w - link_w - 12.0;
                        let link_txt =
                            format_link_speed_into(&mut self.fmt_buf, adapter.link_speed_bps);
                        self.painter.draw_text(
                            link_txt,
                            Rect::new(link_x, rr.y + 7.0, link_w, 16.0),
                            FontStyle::SmallMono,
                            TextAlign::Right,
                            t.text_3,
                        );
                    }
                    let rate_txt = format_net_pair_into(
                        &mut self.fmt_buf,
                        adapter.rx_bytes_per_sec,
                        adapter.tx_bytes_per_sec,
                    );
                    self.painter.draw_text(
                        rate_txt,
                        Rect::new(rr.x + rr.w - rates_w - 10.0, rr.y + 7.0, rates_w, 16.0),
                        FontStyle::SmallMono,
                        TextAlign::Right,
                        if selected { t.text_1 } else { t.text_2 },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: rr,
                        action: UiAction::SelectNetAdapter(Some(adapter.luid)),
                    });
                }
                self.painter.pop_clip();
            }
        }
        self.perf_text = Some((title, big_val, max_val, stats));
    }

    fn draw_history_panel(&mut self, right_r: Rect, px: f32, pw: f32) {
        let t = self.theme;
        let seg1_w = 64.0;
        let seg2_w = 56.0;
        let track_w = seg1_w + seg2_w + 8.0;
        let seg_y = (right_r.y + 20.0 + (44.0 - 28.0) * 0.5).round();
        let track_r = Rect::new((px + pw - track_w).round(), seg_y, track_w, 28.0);

        let metric_items = [
            ("CPU", HistoryMetric::Cpu),
            ("内存", HistoryMetric::Memory),
            ("磁盘", HistoryMetric::Disk),
            ("网络", HistoryMetric::Network),
        ];
        let seg_pad = 3.0;
        let seg_gap = 2.0;
        let m_seg_w = 48.0;
        let metric_track_w = m_seg_w * 4.0 + seg_gap * 3.0 + seg_pad * 2.0;
        let metric_track_r = Rect::new(
            (track_r.x - metric_track_w - 10.0).round(),
            seg_y,
            metric_track_w,
            28.0,
        );

        let now = now_unix_secs();
        let window_secs = if self.history_window_7d {
            SEVEN_DAYS_SECS
        } else {
            ONE_DAY_SECS
        };
        let cutoff = now.saturating_sub(window_secs);
        let key = (
            self.history_points.len(),
            now / 60,
            self.history_window_7d,
            self.history_metric,
        );
        let history_changed = self.history_cache_key != Some(key);
        if history_changed {
            self.history_start = self
                .history_points
                .partition_point(|p| p.timestamp_secs < cutoff);
            let points = &self.history_points[self.history_start..];
            self.history_summary = summarize_history(&points.iter().collect::<Vec<_>>());
            self.history_cpu.clear();
            for point in points {
                let val = match self.history_metric {
                    HistoryMetric::Cpu => point.cpu_percent,
                    HistoryMetric::Memory => point.memory_percent,
                    HistoryMetric::Disk => point.disk_kbps as f32 / 1024.0,
                    HistoryMetric::Network => point.net_kbps as f32 / 1024.0,
                };
                self.history_cpu.push(val);
            }
            self.history_max = match self.history_metric {
                HistoryMetric::Cpu | HistoryMetric::Memory => 100.0,
                HistoryMetric::Disk | HistoryMetric::Network => {
                    (self.history_cpu.iter().copied().fold(0.0_f32, f32::max) * 1.15).max(2.0)
                }
            };
            self.history_revision = self.history_revision.wrapping_add(1);
            self.history_cache_key = Some(key);
        }

        let pts_len = self.history_points.len().saturating_sub(self.history_start);
        let title_w = (metric_track_r.x - px - 12.0).max(90.0);
        self.painter.draw_text(
            "历史记录",
            Rect::new(px, right_r.y + 20.0, title_w, 24.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        let mut sub_buf = std::mem::take(&mut self.label_buf);
        let win_label = if self.history_window_7d {
            "7 天"
        } else {
            "24 小时"
        };
        let sub_text = format_text(
            &mut sub_buf,
            format_args!("最近 {win_label} · {pts_len} 条记录"),
        );
        self.painter.draw_text(
            sub_text,
            Rect::new(px, right_r.y + 46.0, title_w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.label_buf = sub_buf;

        self.painter.fill_rounded_rect(metric_track_r, 7.0, t.track);
        self.painter
            .stroke_rounded_rect(metric_track_r, 7.0, 1.0, t.border);
        let overlay_open = self.any_overlay_open();
        let seg_h = (metric_track_r.h - seg_pad * 2.0).round();
        for (i, &(label, metric)) in metric_items.iter().enumerate() {
            let sr = Rect::new(
                (metric_track_r.x + seg_pad + i as f32 * (m_seg_w + seg_gap)).round(),
                (metric_track_r.y + seg_pad).round(),
                m_seg_w,
                seg_h,
            );
            let active = self.history_metric == metric;
            let hovered = !overlay_open && sr.contains(self.hover_pos.0, self.hover_pos.1);
            if active {
                self.painter.fill_rounded_rect(sr, 5.0, t.panel);
                self.painter
                    .stroke_rounded_rect(sr, 5.0, 1.0, t.border_strong);
            } else if hovered {
                self.painter.fill_rounded_rect(sr, 5.0, t.hover);
            }
            self.painter.draw_text(
                label,
                sr,
                FontStyle::Small,
                TextAlign::Center,
                if active { t.text_1 } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: sr,
                action: UiAction::SetHistoryMetric(metric),
            });
        }

        self.draw_segmented_two(
            track_r,
            seg1_w,
            "24 小时",
            "7 天",
            !self.history_window_7d,
            self.history_seg_x,
            UiAction::SetHistoryWindow7d(false),
            UiAction::SetHistoryWindow7d(true),
        );

        let chart_y = right_r.y + 78.0;
        let chart_h = (right_r.h - 78.0 - 160.0).clamp(150.0, 320.0);
        let chart_r = Rect::new(px, chart_y, pw, chart_h);
        self.list_viewport = chart_r;
        self.painter.fill_rounded_rect(chart_r, 12.0, t.panel);
        self.painter
            .stroke_rounded_rect(chart_r, 12.0, 1.0, t.border);

        if pts_len == 0 {
            self.painter.draw_text(
                "每 60 秒自动记录一条资源快照（持久化至 %APPDATA%\\Velt\\history.bin）",
                chart_r,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
            return;
        }

        let axis_w = 48.0;
        let plot_r = Rect::new(
            chart_r.x + 12.0 + axis_w,
            chart_r.y + 12.0,
            (chart_r.w - 24.0 - axis_w).max(40.0),
            (chart_r.h - 24.0).max(20.0),
        );
        self.history_plot = plot_r;
        let chart_max = self.history_max;
        let mkind = match self.history_metric {
            HistoryMetric::Cpu => MetricKind::Cpu,
            HistoryMetric::Memory => MetricKind::Memory,
            HistoryMetric::Disk => MetricKind::Disk,
            HistoryMetric::Network => MetricKind::Network,
        };
        let stroke_col = t.metric_color(mkind);
        let mut area_fill = stroke_col;
        area_fill.a = if t.mode == ThemeMode::Dark {
            0.16
        } else {
            0.10
        };
        self.painter.draw_area_chart(
            1,
            self.history_revision,
            plot_r,
            &self.history_cpu,
            chart_max,
            ChartColors {
                stroke: stroke_col,
                fill: area_fill,
                grid: t.border,
            },
        );

        let is_pct = matches!(
            self.history_metric,
            HistoryMetric::Cpu | HistoryMetric::Memory
        );
        let mut axis_buf = std::mem::take(&mut self.label_buf);
        for (frac, y_off) in [
            (1.0_f32, plot_r.y - 2.0),
            (0.5, plot_r.y + plot_r.h * 0.5 - 7.0),
            (0.0, plot_r.y + plot_r.h - 12.0),
        ] {
            let v = chart_max * frac;
            let lbl = if is_pct {
                format_text(&mut axis_buf, format_args!("{v:.0}%"))
            } else {
                format_text(&mut axis_buf, format_args!("{v:.1}M"))
            };
            self.painter.draw_text(
                lbl,
                Rect::new(chart_r.x + 8.0, y_off, axis_w - 4.0, 14.0),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_3,
            );
        }
        self.label_buf = axis_buf;

        self.hit_regions.push(HitRegion {
            rect: chart_r,
            action: UiAction::TogglePinHistoryPoint,
        });

        let hover_idx = if !overlay_open && plot_r.contains(self.hover_pos.0, self.hover_pos.1) {
            if pts_len <= 1 {
                Some(0)
            } else {
                let norm = ((self.hover_pos.0 - plot_r.x) / plot_r.w.max(1.0)).clamp(0.0, 1.0);
                Some((norm * (pts_len - 1) as f32).round() as usize)
            }
        } else {
            None
        };
        self.history_hover_idx = hover_idx;
        let active_idx = hover_idx
            .or(self.history_pinned_idx.filter(|&i| i < pts_len))
            .unwrap_or(pts_len - 1);

        if pts_len >= 2 {
            let step_x = plot_r.w / (pts_len - 1).max(1) as f32;
            let cx = (plot_r.x + active_idx as f32 * step_x).round() + 0.5;
            self.painter
                .draw_line(cx, plot_r.y, cx, plot_r.y + plot_r.h, 1.0, t.border_strong);
            let pad_y = 10.0;
            let usable_h = (plot_r.h - pad_y * 2.0).max(1.0);
            let val_y = plot_r.y + plot_r.h
                - pad_y
                - (self.history_cpu[active_idx] / chart_max).clamp(0.0, 1.0) * usable_h;
            self.painter.fill_circle(cx, val_y, 4.0, stroke_col);
        }

        let stats_y = chart_r.y + chart_r.h + 14.0;
        let stat_h = 58.0;
        let (mut min_v, mut max_v, mut sum_v) = (f32::MAX, 0.0_f32, 0.0_f64);
        for &v in &self.history_cpu {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
            sum_v += v as f64;
        }
        if self.history_cpu.is_empty() {
            min_v = 0.0;
        }
        let avg_v = if self.history_cpu.is_empty() {
            0.0
        } else {
            (sum_v / self.history_cpu.len() as f64) as f32
        };
        let cur_v = self.history_cpu.get(active_idx).copied().unwrap_or(0.0);

        if self.history_point_key != Some((self.history_revision, active_idx)) {
            let fmt_val = |v: f32| {
                if is_pct {
                    format!("{v:.1}%")
                } else {
                    format!("{v:.2} MB/s")
                }
            };
            self.history_summary_text[0] = fmt_val(cur_v);
            self.history_summary_text[1] = fmt_val(avg_v);
            self.history_summary_text[2] = fmt_val(max_v);
            self.history_summary_text[3] = fmt_val(min_v);

            let active_pt = &self.history_points[self.history_start + active_idx];
            let ts_str = format_unix_local(active_pt.timestamp_secs);
            format_text(
                &mut self.history_top_header,
                format_args!("当时 Top 5 繁忙进程 · {ts_str}"),
            );
            for (i, (out, tp)) in self
                .history_top_text
                .iter_mut()
                .zip(&active_pt.top_processes)
                .enumerate()
            {
                format_text(
                    &mut out.0,
                    format_args!(
                        "{}. {}",
                        i + 1,
                        if tp.name.is_empty() { "—" } else { &tp.name }
                    ),
                );
                if tp.name.is_empty() {
                    out.1.clear();
                    out.1.push_str("无记录");
                } else {
                    format_text(
                        &mut out.1,
                        format_args!("{:.1}% · {}M", tp.cpu_percent, tp.memory_mb),
                    );
                }
            }
            self.history_point_key = Some((self.history_revision, active_idx));
        }

        let sw = ((pw - 30.0) / 4.0).max(40.0);
        let cur_label = if hover_idx.is_some() || self.history_pinned_idx.is_some() {
            "选中时刻"
        } else {
            "当前值"
        };
        for (i, (k, v)) in [cur_label, "平均值", "峰值", "最低值"]
            .into_iter()
            .zip(self.history_summary_text.iter())
            .enumerate()
        {
            let sx = px + i as f32 * (sw + 10.0);
            let tile = Rect::new(sx, stats_y, sw, stat_h);
            self.painter.fill_rounded_rect(tile, 9.0, t.panel);
            self.painter.stroke_rounded_rect(tile, 9.0, 1.0, t.border);
            self.painter.draw_text(
                k,
                Rect::new(sx + 12.0, stats_y + 10.0, sw - 24.0, 14.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );
            self.painter.draw_text(
                v,
                Rect::new(sx + 12.0, stats_y + 28.0, sw - 24.0, 20.0),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_1,
            );
        }

        let top_y = stats_y + stat_h + 14.0;
        #[cfg(test)]
        {
            self.history_chart_bottom_y = chart_r.y + chart_r.h;
            self.history_stats_top_y = stats_y;
            self.history_stats_bottom_y = stats_y + stat_h;
            self.history_top_row_y = top_y;
        }
        self.painter.draw_text(
            &self.history_top_header,
            Rect::new(px, top_y, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );

        let pill_y = top_y + 20.0;
        let card_w = ((pw - 32.0) / 5.0).max(70.0);
        for (i, (title, sub)) in self.history_top_text.iter().enumerate() {
            let tr = Rect::new(px + i as f32 * (card_w + 8.0), pill_y, card_w, 42.0);
            self.painter.fill_rounded_rect(tr, 8.0, t.panel);
            self.painter.stroke_rounded_rect(tr, 8.0, 1.0, t.border);
            self.painter.draw_text(
                title,
                Rect::new(tr.x + 8.0, tr.y + 4.0, (tr.w - 16.0).max(16.0), 18.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                sub,
                Rect::new(tr.x + 8.0, tr.y + 22.0, (tr.w - 16.0).max(16.0), 16.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_3,
            );
        }
    }

    fn draw_page_header(&self, r: Rect, title: &str, subtitle: &str, right_text: &str) -> Rect {
        let t = self.theme;
        let hdr = Rect::new(r.x, r.y, r.w, PAGE_HEADER_H);
        let line_y = (hdr.y + hdr.h).round() - 0.5;
        self.painter
            .draw_line(hdr.x, line_y, hdr.x + hdr.w, line_y, 1.0, t.border);
        self.painter.draw_text(
            title,
            Rect::new(hdr.x + 22.0, hdr.y + 8.0, hdr.w - 200.0, 20.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            subtitle,
            Rect::new(hdr.x + 22.0, hdr.y + 29.0, hdr.w - 200.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            right_text,
            Rect::new(hdr.x + hdr.w - 180.0, hdr.y + 18.0, 158.0, 20.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_3,
        );
        Rect::new(
            r.x,
            r.y + PAGE_HEADER_H,
            r.w,
            (r.h - PAGE_HEADER_H).max(1.0),
        )
    }

    fn draw_startup_tab(&mut self, r: Rect) {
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
        let add_btn = Rect::new(r.x + r.w - 126.0, r.y + 13.0, 104.0, 28.0);
        self.painter.draw_text(
            format_text(
                &mut label_buf,
                format_args!("{enabled_cnt} / {} 已启用", startups.len()),
            ),
            Rect::new(add_btn.x - 132.0, r.y + 18.0, 120.0, 20.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_3,
        );
        self.draw_outline_btn(
            add_btn,
            "+ 添加启动项",
            false,
            false,
            UiAction::AddStartupItem,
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
            t.text_3,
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
            t.text_3,
        );
        self.push_col_divider(hdr.x + name_w + cmd_w, hdr, 3, None, Some(c1));
        self.painter.draw_text(
            "来源",
            Rect::new(hdr.x + name_w + cmd_w, hdr.y, src_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
        self.draw_static_col_divider(hdr.x + name_w + cmd_w + src_w, hdr);
        self.painter.draw_text(
            "状态",
            Rect::new(hdr.x + name_w + cmd_w + src_w, hdr.y, state_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );

        let list_y = body.y + COLHDR_H;
        self.list_viewport = Rect::new(body.x, list_y, body.w, (body.h - COLHDR_H).max(1.0));
        let stride = self.row_height() + 1.0;
        self.list_content_h = startups.len() as f32 * stride + 8.0;
        self.clamp_list_scroll(self.list_viewport.h, self.list_content_h);
        let first_idx = (self.scroll_offset / stride).floor().max(0.0) as usize;
        let visible_cnt = ((self.list_viewport.h / stride).ceil() as usize) + 2;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(self.list_viewport);

        for (idx, item) in startups
            .iter()
            .enumerate()
            .take((first_idx + visible_cnt).min(startups.len()))
            .skip(first_idx)
        {
            let ry = (list_y + 2.0 + idx as f32 * stride - self.scroll_offset).round();
            if ry + self.row_height() < list_y || ry > body.y + body.h {
                continue;
            }
            let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());
            let ctx_selected = self.is_context_startup(&item.id);
            if ctx_selected {
                self.painter.fill_rounded_rect(rr, 8.0, t.selected);
                self.draw_row_accent(rr);
            } else if !self.run_modal_open
                && !self.context_menu.open
                && rr.contains(self.hover_pos.0, self.hover_pos.1)
            {
                self.painter.fill_rounded_rect(rr, 8.0, t.hover);
            }
            let exe = exes.get(idx).map_or("", String::as_str);
            self.draw_process_icon(exe, Rect::new(rr.x + 10.0, rr.y + 9.0, 18.0, 18.0));
            self.painter.draw_text(
                &item.name,
                Rect::new(rr.x + 36.0, rr.y, name_w - 40.0, rr.h),
                FontStyle::BodyMedium,
                TextAlign::Left,
                t.text_1,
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
                t.text_3,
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
                t.text_3,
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
                    can_delete: item.source == StartupSource::RegistryCurrentUser,
                },
            });
        }
        self.startups = startups;
        self.startup_exes = exes;
        self.label_buf = label_buf;
        self.painter.pop_clip();
        self.clip_regions_since(hit_start, dbl_start, rclick_start, self.list_viewport);
    }

    fn draw_users_tab(&mut self, r: Rect, state: &AppState) {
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
            t.text_3,
        );
        let mut cx = hdr.x + user_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "会话",
            Rect::new(cx, hdr.y, sess_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
        cx += sess_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "状态",
            Rect::new(cx, hdr.y, st_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
        cx += st_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "CPU",
            Rect::new(cx, hdr.y, cpu_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
        cx += cpu_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "内存",
            Rect::new(cx, hdr.y, mem_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
        cx += mem_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "操作",
            Rect::new(cx, hdr.y, act_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );

        let list_y = body.y + COLHDR_H;
        self.list_viewport = Rect::new(body.x, list_y, body.w, (body.h - COLHDR_H).max(1.0));
        let stride = self.row_height() + 1.0;
        self.list_content_h = rows.len() as f32 * stride + 8.0;
        self.clamp_list_scroll(self.list_viewport.h, self.list_content_h);
        let first_idx = (self.scroll_offset / stride).floor().max(0.0) as usize;
        let visible_cnt = ((self.list_viewport.h / stride).ceil() as usize) + 2;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(self.list_viewport);

        for (idx, u) in rows.iter().enumerate().skip(first_idx).take(visible_cnt) {
            let ry = (list_y + 2.0 + idx as f32 * stride - self.scroll_offset).round();
            if ry + self.row_height() < list_y || ry > body.y + body.h {
                continue;
            }
            let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());
            let ctx_selected = self.is_context_session(u.session_id);
            if ctx_selected {
                self.painter.fill_rounded_rect(rr, 8.0, t.selected);
                self.draw_row_accent(rr);
            } else if !self.run_modal_open
                && !self.context_menu.open
                && rr.contains(self.hover_pos.0, self.hover_pos.1)
            {
                self.painter.fill_rounded_rect(rr, 8.0, t.hover);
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
                t.text_1,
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
                t.text_3,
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
                format_text(&mut self.fmt_buf, format_args!("{:.1}%", u.cpu_percent)),
                Rect::new(vx, rr.y, cpu_w, rr.h),
                FontStyle::Mono,
                TextAlign::Center,
                t.text_2,
            );
            vx += cpu_w;
            self.painter.draw_text(
                format_mem_into(&mut self.fmt_buf, u.memory_bytes),
                Rect::new(vx, rr.y, mem_w, rr.h),
                FontStyle::Mono,
                TextAlign::Center,
                t.text_2,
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
                t.text_2,
            );
            self.painter.draw_text(
                "注销",
                logoff_r,
                FontStyle::Small,
                TextAlign::Center,
                t.danger,
            );
            self.hit_regions.push(HitRegion {
                rect: disc_r,
                action: UiAction::DisconnectSession(u.session_id),
            });
            self.hit_regions.push(HitRegion {
                rect: logoff_r,
                action: UiAction::LogoffSession(u.session_id),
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
        self.painter.pop_clip();
        self.clip_regions_since(hit_start, dbl_start, rclick_start, self.list_viewport);
        self.cached_users = rows;
    }

    fn draw_services_tab(&mut self, r: Rect, state: &AppState) {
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
        let body = self.draw_page_header(
            r,
            "Windows 服务",
            "查看与控制本机系统服务（SCM）",
            format_text(
                &mut label_buf,
                format_args!("{running} / {} 运行中", matching_indices.len()),
            ),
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
            t.text_3,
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
            t.text_3,
        );
        cx += pid_w;
        self.push_col_divider(cx, hdr, 2, Some(c1), None);
        self.painter.draw_text(
            "描述",
            Rect::new(cx + 12.0, hdr.y, (desc_w - 12.0).max(20.0), hdr.h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        cx += desc_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "状态",
            Rect::new(cx, hdr.y, st_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
        cx += st_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "启动类型",
            Rect::new(cx, hdr.y, type_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );
        cx += type_w;
        self.draw_static_col_divider(cx, hdr);
        self.painter.draw_text(
            "操作",
            Rect::new(cx, hdr.y, act_w, hdr.h),
            FontStyle::Small,
            TextAlign::Center,
            t.text_3,
        );

        let list_y = body.y + COLHDR_H;
        self.list_viewport = Rect::new(body.x, list_y, body.w, (body.h - COLHDR_H).max(1.0));
        let stride = self.row_height() + 1.0;
        self.list_content_h = matching_indices.len() as f32 * stride + 8.0;
        self.clamp_list_scroll(self.list_viewport.h, self.list_content_h);
        let first_idx = (self.scroll_offset / stride).floor().max(0.0) as usize;
        let visible_cnt = ((self.list_viewport.h / stride).ceil() as usize) + 2;
        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(self.list_viewport);

        for (disp_i, &svc_idx) in matching_indices
            .iter()
            .enumerate()
            .skip(first_idx)
            .take(visible_cnt)
        {
            let s = &self.services[svc_idx];
            let ry = (list_y + 2.0 + disp_i as f32 * stride - self.scroll_offset).round();
            if ry + self.row_height() < list_y || ry > body.y + body.h {
                continue;
            }
            let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());
            let ctx_selected = self.is_context_service(&s.name);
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
            self.painter.draw_text(
                &s.name,
                Rect::new(vx + 12.0, rr.y, (name_w - 18.0).max(20.0), rr.h),
                FontStyle::Mono,
                TextAlign::Left,
                t.text_1,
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
                t.text_3,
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
                t.text_2,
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
                t.text_3,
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
                t.text_2,
            );
            self.painter.draw_text(
                "重启",
                restart_r,
                FontStyle::Small,
                TextAlign::Center,
                t.text_2,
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
        self.painter.pop_clip();
        self.clip_regions_since(hit_start, dbl_start, rclick_start, self.list_viewport);
        self.cached_svc_indices = matching_indices;
        self.label_buf = label_buf;
    }

    pub fn hunter_filtered_ports<'a>(&self, state: &'a AppState) -> Vec<&'a ListeningPort> {
        let Some(snap) = &state.latest else {
            return Vec::new();
        };
        self.hunter_filtered_port_indices(state)
            .into_iter()
            .map(|i| &snap.ports[i])
            .collect()
    }

    fn hunter_filtered_port_indices(&self, state: &AppState) -> Vec<usize> {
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

    fn draw_hunter_tab(&mut self, r: Rect, state: &AppState) {
        let mut label_buf = std::mem::take(&mut self.label_buf);
        let t = self.theme;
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
                format_args!("{} 个监听端点", filtered_ports.len()),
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
        let card_r = Rect::new(px, body.y + 8.0, pw, 126.0);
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
            self.painter.draw_text(
                "支持 :8080 / 8080 / 协议关键字实时过滤",
                Rect::new(
                    seg_r.x + seg_r.w + 12.0,
                    seg_r.y,
                    (pw - 210.0).max(80.0),
                    28.0,
                ),
                FontStyle::Small,
                TextAlign::Right,
                t.text_3,
            );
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
                self.painter.stroke_rounded_rect(
                    inp_r,
                    7.0,
                    1.0,
                    if self.hunter_file_focused {
                        t.accent
                    } else {
                        t.border
                    },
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
                    self.hunter_file_focused,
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
                self.painter.stroke_rounded_rect(
                    inp_r,
                    7.0,
                    1.0,
                    if self.hunter_port_focused {
                        t.accent
                    } else {
                        t.border
                    },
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
                    self.hunter_port_focused,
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
            }
        }

        let table_top = card_r.y + card_r.h + 10.0;
        let hdr = Rect::new(px, table_top + 4.0, pw, COLHDR_H - 4.0);
        let list_y = table_top + COLHDR_H;
        let list_h = (body.y + body.h - list_y).max(1.0);
        self.list_viewport = Rect::new(body.x, list_y, body.w, list_h);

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
                        self.list_viewport,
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
                        self.list_viewport,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_3,
                    );
                    self.label_buf = label_buf;
                    return;
                }
                if self.hunter_lockers.is_empty() {
                    let cy = self.list_viewport.y + self.list_viewport.h * 0.36;
                    self.painter.draw_text(
                        "当前无进程占用该文件",
                        Rect::new(self.list_viewport.x, cy, self.list_viewport.w, 24.0),
                        FontStyle::BodyMedium,
                        TextAlign::Center,
                        t.text_1,
                    );
                    if let Some(q) = &self.hunter_queried_path {
                        self.painter.draw_text(
                            q,
                            Rect::new(
                                self.list_viewport.x + 24.0,
                                cy + 26.0,
                                self.list_viewport.w - 48.0,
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
                self.list_content_h = self.hunter_lockers.len() as f32 * stride + 8.0;
                self.clamp_list_scroll(self.list_viewport.h, self.list_content_h);
                let first_idx = (self.scroll_offset / stride).floor().max(0.0) as usize;
                let visible_cnt = ((self.list_viewport.h / stride).ceil() as usize) + 2;
                let hit_start = self.hit_regions.len();
                let dbl_start = self.dbl_regions.len();
                let rclick_start = self.rclick_regions.len();
                self.painter.push_clip(self.list_viewport);
                let lockers = std::mem::take(&mut self.hunter_lockers);

                for (idx, row) in lockers.iter().enumerate().skip(first_idx).take(visible_cnt) {
                    let ry = (list_y + 2.0 + idx as f32 * stride - self.scroll_offset).round();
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
                        },
                    });
                }
                self.painter.pop_clip();
                self.clip_regions_since(hit_start, dbl_start, rclick_start, self.list_viewport);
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

                if filtered_ports.is_empty() {
                    let msg = if self.hunter_port_input.trim().is_empty() {
                        "当前没有监听中的 TCP/UDP 端口"
                    } else {
                        "未找到匹配的监听端口"
                    };
                    self.painter.draw_text(
                        msg,
                        self.list_viewport,
                        FontStyle::Small,
                        TextAlign::Center,
                        t.text_3,
                    );
                    self.label_buf = label_buf;
                    return;
                }

                let stride = self.row_height() + 1.0;
                self.list_content_h = filtered_ports.len() as f32 * stride + 8.0;
                self.clamp_list_scroll(self.list_viewport.h, self.list_content_h);
                let first_idx = (self.scroll_offset / stride).floor().max(0.0) as usize;
                let visible_cnt = ((self.list_viewport.h / stride).ceil() as usize) + 2;
                let hit_start = self.hit_regions.len();
                let dbl_start = self.dbl_regions.len();
                let rclick_start = self.rclick_regions.len();
                self.painter.push_clip(self.list_viewport);

                for (idx, &index) in filtered_ports
                    .iter()
                    .enumerate()
                    .skip(first_idx)
                    .take(visible_cnt)
                {
                    let Some(p) = state.latest.as_ref().and_then(|s| s.ports.get(index)) else {
                        continue;
                    };
                    let ry = (list_y + 2.0 + idx as f32 * stride - self.scroll_offset).round();
                    if ry + self.row_height() < list_y || ry > body.y + body.h {
                        continue;
                    }
                    let rr = Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_height());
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
                    let proto_txt = match p.protocol {
                        PortProtocol::Tcp => "TCP",
                        PortProtocol::Udp => "UDP",
                    };
                    let proto_badge_w = 38.0;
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
                self.painter.pop_clip();
                self.clip_regions_since(hit_start, dbl_start, rclick_start, self.list_viewport);
                self.cached_ports = filtered_ports;
            }
        }
        self.label_buf = label_buf;
    }

    fn draw_memory_cleaner_tab(&mut self, r: Rect, _state: &AppState) {
        let t = self.theme;
        let body = self.draw_page_header(
            r,
            "内存清理",
            "查看内存分布、选择清理项目并设置自动清理",
            "",
        );
        self.list_viewport = body;
        let log_rows = self.mem_clean_logs.len().max(1);
        let log_card_h = (log_rows as f32 * 40.0 + 8.0).max(56.0);
        let total_content_h = 18.0
            + 166.0
            + 20.0
            + 22.0
            + 3.0 * (66.0 + 10.0)
            + 12.0
            + 22.0
            + 116.0
            + 22.0
            + 22.0
            + log_card_h
            + 24.0;
        self.list_content_h = total_content_h.max(body.h);
        self.clamp_list_scroll(body.h, self.list_content_h);

        let pw = (body.w - 64.0)
            .clamp(540.0, 820.0)
            .min(body.w - 32.0)
            .max(280.0);
        let px = (body.x + (body.w - pw) * 0.5).floor();
        let mut y = (body.y + 18.0 - self.scroll_offset).round();

        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(body);

        let ov = self.memory_overview;
        let phys_pct = if ov.phys_total_bytes > 0 {
            (ov.phys_used_bytes as f32 / ov.phys_total_bytes as f32) * 100.0
        } else {
            0.0
        };
        let commit_pct = if ov.commit_limit_bytes > 0 {
            (ov.commit_total_bytes as f32 / ov.commit_limit_bytes as f32) * 100.0
        } else {
            0.0
        };

        // Top 3-column overview card
        let ov_card_h = 166.0;
        let ov_card = Rect::new(px, y, pw, ov_card_h);
        self.painter.fill_rounded_rect(ov_card, 10.0, t.panel);
        self.painter
            .stroke_rounded_rect(ov_card, 10.0, 1.0, t.border);

        let col_w = ((pw - 32.0) / 3.0).max(120.0);
        // Col 1: Physical Memory
        let c1 = Rect::new(px + 16.0, y + 14.0, col_w - 12.0, 92.0);
        self.painter.draw_text(
            "物理内存 (Physical)",
            Rect::new(c1.x, c1.y, c1.w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            &format!("{:.1}%", phys_pct),
            Rect::new(c1.x, c1.y + 20.0, c1.w, 26.0),
            FontStyle::KpiValue,
            TextAlign::Left,
            t.text_1,
        );
        self.draw_clean_progress_bar(c1.x, c1.y + 52.0, c1.w, 5.0, phys_pct);
        self.painter.draw_text(
            &format!(
                "已用 {} / {} · 可用 {}",
                format_freed_bytes(ov.phys_used_bytes),
                format_freed_bytes(ov.phys_total_bytes),
                format_freed_bytes(ov.phys_avail_bytes),
            ),
            Rect::new(c1.x, c1.y + 64.0, c1.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_2,
        );

        // Col 2: Commit / Page File
        let c2 = Rect::new(px + 16.0 + col_w, y + 14.0, col_w - 12.0, 92.0);
        self.painter.draw_line(
            c2.x - 8.0,
            c2.y + 4.0,
            c2.x - 8.0,
            c2.y + 80.0,
            1.0,
            t.border,
        );
        self.painter.draw_text(
            "提交内存 (Commit / Page)",
            Rect::new(c2.x, c2.y, c2.w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            &format!("{:.1}%", commit_pct),
            Rect::new(c2.x, c2.y + 20.0, c2.w, 26.0),
            FontStyle::KpiValue,
            TextAlign::Left,
            t.text_1,
        );
        self.draw_clean_progress_bar(c2.x, c2.y + 52.0, c2.w, 5.0, commit_pct);
        self.painter.draw_text(
            &format!(
                "已提交 {} / {}",
                format_freed_bytes(ov.commit_total_bytes),
                format_freed_bytes(ov.commit_limit_bytes),
            ),
            Rect::new(c2.x, c2.y + 64.0, c2.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_2,
        );

        // Col 3: System Cache & Kernel Pool
        let c3 = Rect::new(px + 16.0 + col_w * 2.0, y + 14.0, col_w - 12.0, 92.0);
        self.painter.draw_line(
            c3.x - 8.0,
            c3.y + 4.0,
            c3.x - 8.0,
            c3.y + 80.0,
            1.0,
            t.border,
        );
        self.painter.draw_text(
            "系统缓存与内核池",
            Rect::new(c3.x, c3.y, c3.w, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            &format!("文件缓存 {}", format_freed_bytes(ov.system_cache_bytes)),
            Rect::new(c3.x, c3.y + 24.0, c3.w, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            &format!("分页内核池 {}", format_freed_bytes(ov.kernel_paged_bytes)),
            Rect::new(c3.x, c3.y + 46.0, c3.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_2,
        );
        self.painter.draw_text(
            &format!("非分页池 {}", format_freed_bytes(ov.kernel_nonpaged_bytes)),
            Rect::new(c3.x, c3.y + 64.0, c3.w, 16.0),
            FontStyle::SmallMono,
            TextAlign::Left,
            t.text_2,
        );

        // Overview Card Footer Action Bar (primary action + stats)
        let bar_y = y + 112.0;
        self.painter
            .draw_line(px, bar_y + 0.5, px + pw, bar_y + 0.5, 1.0, t.border);
        let btn_y = bar_y + 12.0;
        self.draw_primary_btn(
            Rect::new(px + 16.0, btn_y, 112.0, 30.0),
            "立即清理内存",
            UiAction::CleanMemoryCustom,
        );
        let gentle_on = self.mem_targets == MemoryCleanTargets::gentle();
        let deep_on = self.mem_targets == MemoryCleanTargets::deep();
        let ws_only = self.mem_targets
            == MemoryCleanTargets {
                working_sets: true,
                low_priority_standby: false,
                standby_list: false,
                system_file_cache: false,
                modified_page_list: false,
                combine_pages: false,
            };

        let last_txt = self
            .mem_last_freed_bytes
            .map(format_freed_bytes)
            .unwrap_or_else(|| "—".to_owned());
        let total_txt = format_freed_bytes(self.mem_session_freed_bytes);
        self.painter.draw_text(
            &format!("上次释放 {last_txt} · 会话累计 {total_txt}"),
            Rect::new(px + 140.0, btn_y, (pw - 156.0).max(80.0), 30.0),
            FontStyle::SmallMono,
            TextAlign::Right,
            t.text_2,
        );
        y += ov_card_h + 20.0;

        // 6-item Checkable Clean Region Matrix (2-column grid) + right-aligned presets
        self.painter.draw_text(
            "清理区域矩阵（勾选状态自动持久化）",
            Rect::new(px, y + 4.0, (pw - 240.0).max(120.0), 18.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let preset_w = 70.0;
        let preset_x = px + pw - (preset_w * 3.0 + 12.0);
        self.draw_outline_btn(
            Rect::new(preset_x, y, preset_w, 24.0),
            "温和推荐",
            gentle_on,
            false,
            UiAction::ApplyMemPreset(0),
        );
        self.draw_outline_btn(
            Rect::new(preset_x + preset_w + 6.0, y, preset_w, 24.0),
            "深度全清",
            deep_on,
            false,
            UiAction::ApplyMemPreset(1),
        );
        self.draw_outline_btn(
            Rect::new(preset_x + (preset_w + 6.0) * 2.0, y, preset_w, 24.0),
            "仅工作集",
            ws_only,
            false,
            UiAction::ApplyMemPreset(2),
        );
        y += 30.0;

        let targets = [
            (
                0usize,
                "进程工作集 (Working Sets)",
                "收缩进程闲置物理页，立竿见影",
                "安全",
                false,
                self.mem_targets.working_sets,
            ),
            (
                1,
                "低优先级备用列表 (Standby · Low)",
                "释放低优先级系统缓存页，几乎无感",
                "安全",
                false,
                self.mem_targets.low_priority_standby,
            ),
            (
                2,
                "全量备用列表 (Standby · Full)",
                "强力释放全部备用缓存，冷启动略慢",
                "强力",
                true,
                self.mem_targets.standby_list,
            ),
            (
                5,
                "物理页合并去重 (Combine Lists)",
                "合并相同只读物理页降低实际占用",
                "安全",
                false,
                self.mem_targets.combine_pages,
            ),
            (
                3,
                "系统文件缓存 (System File Cache)",
                "清空 Windows 系统文件读写缓存",
                "强力",
                true,
                self.mem_targets.system_file_cache,
            ),
            (
                4,
                "已修改页面落盘 (Modified List)",
                "将未落盘脏页写入页面文件后释放",
                "强力",
                true,
                self.mem_targets.modified_page_list,
            ),
        ];

        let cell_gap = 10.0;
        let cell_w = ((pw - cell_gap) * 0.5).max(160.0);
        let cell_h = 66.0;
        for (i, (idx, name, desc, tag, is_power, checked)) in targets.into_iter().enumerate() {
            let col = i % 2;
            let row = i / 2;
            let cx = px + col as f32 * (cell_w + cell_gap);
            let cy = y + row as f32 * (cell_h + cell_gap);
            let cr = Rect::new(cx, cy, cell_w, cell_h);
            let hovered =
                !self.any_overlay_open() && cr.contains(self.hover_pos.0, self.hover_pos.1);
            self.painter
                .fill_rounded_rect(cr, 9.0, if hovered { t.hover } else { t.panel });
            self.painter.stroke_rounded_rect(
                cr,
                9.0,
                1.0,
                if checked { t.accent } else { t.border },
            );

            let box_r = Rect::new(cr.x + 14.0, cr.y + 14.0, 16.0, 16.0);
            if checked {
                self.painter.fill_rounded_rect(box_r, 4.0, t.accent);
                self.painter.draw_text(
                    "✓",
                    box_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    t.accent_inv,
                );
            } else {
                self.painter.fill_rounded_rect(box_r, 4.0, t.subtle);
                self.painter
                    .stroke_rounded_rect(box_r, 4.0, 1.0, t.border_strong);
            }

            let tag_r = Rect::new(cr.x + cr.w - 50.0, cr.y + 12.0, 36.0, 18.0);
            self.painter.fill_rounded_rect(
                tag_r,
                4.0,
                if is_power {
                    fade_color(t.amber, 0.16)
                } else {
                    t.subtle
                },
            );
            self.painter.draw_text(
                tag,
                tag_r,
                FontStyle::Small,
                TextAlign::Center,
                if is_power { t.amber } else { t.text_2 },
            );

            self.painter.draw_text(
                name,
                Rect::new(cr.x + 38.0, cr.y + 12.0, (cr.w - 94.0).max(40.0), 20.0),
                FontStyle::BodyMedium,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                desc,
                Rect::new(cr.x + 38.0, cr.y + 36.0, (cr.w - 52.0).max(40.0), 16.0),
                FontStyle::Small,
                TextAlign::Left,
                t.text_3,
            );

            self.hit_regions.push(HitRegion {
                rect: cr,
                action: UiAction::ToggleMemTarget(idx),
            });
        }
        y += 3.0 * (cell_h + cell_gap) + 12.0;

        // Auto-Clean Policy Card
        self.painter.draw_text(
            "自动清理",
            Rect::new(px, y, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        y += 22.0;

        let policy_h = 116.0;
        let policy_card = Rect::new(px, y, pw, policy_h);
        self.painter.fill_rounded_rect(policy_card, 10.0, t.panel);
        self.painter
            .stroke_rounded_rect(policy_card, 10.0, 1.0, t.border);

        // Row 1: Threshold
        self.painter.draw_text(
            "物理内存超阈值自动清理",
            Rect::new(px + 16.0, y + 10.0, pw - 310.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            "达到设定物理内存百分比后自动执行清理（5 分钟冷却防抖）",
            Rect::new(px + 16.0, y + 30.0, pw - 310.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let thresh_opts: [(Option<u8>, &str); 5] = [
            (None, "关闭"),
            (Some(75), "75%"),
            (Some(80), "80%"),
            (Some(85), "85%"),
            (Some(90), "90%"),
        ];
        let tb_w = 48.0;
        let tb_gap = 6.0;
        let mut tbx = px + pw - 16.0 - (5.0 * tb_w + 4.0 * tb_gap);
        for (val, lbl) in thresh_opts {
            self.draw_outline_btn(
                Rect::new(tbx, y + 15.0, tb_w, 28.0),
                lbl,
                self.auto_clean_mem_threshold == val,
                false,
                UiAction::SetAutoCleanThreshold(val),
            );
            tbx += tb_w + tb_gap;
        }
        self.painter
            .draw_line(px, y + 58.5, px + pw, y + 58.5, 1.0, t.border);

        // Row 2: Interval
        self.painter.draw_text(
            "定时周期自动清理",
            Rect::new(px + 16.0, y + 68.0, pw - 290.0, 18.0),
            FontStyle::BodyMedium,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            "按固定周期在后台自动按当前勾选区域清理内存",
            Rect::new(px + 16.0, y + 88.0, pw - 290.0, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        let int_opts: [(Option<u16>, &str); 4] = [
            (None, "关闭"),
            (Some(15), "15 分钟"),
            (Some(30), "30 分钟"),
            (Some(60), "60 分钟"),
        ];
        let ib_w = 60.0;
        let mut ibx = px + pw - 16.0 - (4.0 * ib_w + 3.0 * tb_gap);
        for (val, lbl) in int_opts {
            self.draw_outline_btn(
                Rect::new(ibx, y + 73.0, ib_w, 28.0),
                lbl,
                self.auto_clean_interval_mins == val,
                false,
                UiAction::SetAutoCleanInterval(val),
            );
            ibx += ib_w + tb_gap;
        }
        y += policy_h + 22.0;

        // Clean Logs Card
        self.painter.draw_text(
            "最近清理记录",
            Rect::new(px, y, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        y += 22.0;

        let log_rows = self.mem_clean_logs.len().max(1);
        let log_card_h = (log_rows as f32 * 40.0 + 8.0).max(56.0);
        let log_card = Rect::new(px, y, pw, log_card_h);
        self.painter.fill_rounded_rect(log_card, 10.0, t.panel);
        self.painter
            .stroke_rounded_rect(log_card, 10.0, 1.0, t.border);

        if self.mem_clean_logs.is_empty() {
            self.painter.draw_text(
                "暂无清理记录 · 点击上方「立即清理内存」开始首次记录",
                log_card,
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
        } else {
            for (idx, entry) in self.mem_clean_logs.iter().enumerate() {
                let ry = y + 4.0 + idx as f32 * 40.0;
                if idx > 0 {
                    self.painter.draw_line(
                        px + 16.0,
                        ry + 0.5,
                        px + pw - 16.0,
                        ry + 0.5,
                        1.0,
                        t.border,
                    );
                }
                let time_str = format_unix_local(entry.timestamp_unix);
                let short_time = time_str.split_whitespace().last().unwrap_or(&time_str);
                self.painter.draw_text(
                    short_time,
                    Rect::new(px + 16.0, ry, 76.0, 40.0),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    t.text_3,
                );
                let trig_r = Rect::new(px + 96.0, ry + 10.0, 44.0, 20.0);
                self.painter.fill_rounded_rect(trig_r, 5.0, t.accent_soft);
                self.painter.draw_text(
                    entry.trigger,
                    trig_r,
                    FontStyle::Small,
                    TextAlign::Center,
                    t.text_1,
                );
                let summary = if entry.freed_bytes > 0 {
                    format!(
                        "{}% → {}% · 释放 {}",
                        entry.before_pct,
                        entry.after_pct,
                        format_freed_bytes(entry.freed_bytes)
                    )
                } else {
                    format!("{}% → {}% · 已整理", entry.before_pct, entry.after_pct)
                };
                self.painter.draw_text(
                    &summary,
                    Rect::new(px + 150.0, ry, pw - 166.0, 40.0),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    t.text_1,
                );
            }
        }
        let _ = log_card_h;

        self.painter.pop_clip();
        self.clip_regions_since(hit_start, dbl_start, rclick_start, body);
    }

    fn draw_clean_progress_bar(&self, x: f32, y: f32, w: f32, h: f32, pct: f32) {
        let t = self.theme;
        self.painter
            .fill_rounded_rect(Rect::new(x, y, w, h), h * 0.5, t.track);
        let fill_w = (w * (pct.clamp(0.0, 100.0) / 100.0)).max(if pct > 0.0 { 3.0 } else { 0.0 });
        if fill_w > 0.0 {
            let color = if pct > 90.0 {
                t.danger
            } else if pct > 75.0 {
                t.amber
            } else {
                t.accent
            };
            self.painter
                .fill_rounded_rect(Rect::new(x, y, fill_w, h), h * 0.5, color);
        }
    }

    fn draw_settings_tab(&mut self, r: Rect, state: &AppState) {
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
        self.list_viewport = scroll_body;
        let content_top = scroll_body.y + 18.0;
        let mut y = content_top - self.scroll_offset;

        let hit_start = self.hit_regions.len();
        let dbl_start = self.dbl_regions.len();
        let rclick_start = self.rclick_regions.len();
        self.painter.push_clip(scroll_body);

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
                let c1_r5_h = Self::setting_seg_row_h(pw, 226.0, 220.0);
                let c1_r6_h = Self::setting_seg_row_h(pw, 100.0, 220.0);
                let c1_r7_h = Self::setting_seg_row_h(pw, 258.0, 340.0);
                let c1_r8_h = 58.0;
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
                    + c1_r8_h;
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
                self.painter.fill_rounded_rect(
                    hex_inp_r,
                    7.0,
                    if self.custom_accent_focused {
                        t.surface
                    } else {
                        t.subtle
                    },
                );
                self.painter.stroke_rounded_rect(
                    hex_inp_r,
                    7.0,
                    1.0,
                    if self.custom_accent_focused {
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
                    self.custom_accent_focused,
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
                    "选择系统托盘图标显示样式",
                    &[
                        (
                            "应用图标",
                            self.tray_icon_style == 0,
                            UiAction::SetTrayIconStyle(0),
                        ),
                        (
                            "实时柱状",
                            self.tray_icon_style == 1,
                            UiAction::SetTrayIconStyle(1),
                        ),
                        (
                            "占用数字",
                            self.tray_icon_style == 2,
                            UiAction::SetTrayIconStyle(2),
                        ),
                    ],
                    226.0,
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
                let pill_card_h =
                    p_r0_h + p_r1_h + p_r2_h + p_r3_h + p_r4_h + p_r5_h + p_r6_h + p_r7_h + p_r8_h;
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
                let card2_h = 58.0 + 58.0 + 58.0 + uac_h;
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
                    "通过 HKCU\\...\\Run 注册表项随当前用户登录自动启动",
                    self.launch_at_startup,
                    UiAction::ToggleLaunchAtStartup,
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
                let c3_r0_h = Self::setting_seg_row_h(pw, 204.0, 260.0);
                let c3_r1_h = 58.0;
                let card3_h = c3_r0_h + c3_r1_h;
                let card3 = Rect::new(px, y, pw, card3_h);
                self.painter.fill_rounded_rect(card3, 10.0, t.panel);
                self.painter.stroke_rounded_rect(card3, 10.0, 1.0, t.border);

                let pref = self.painter.render_preference();
                self.draw_setting_row_seg(
                    Rect::new(px, y, pw, c3_r0_h),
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
                    y + c3_r0_h + 0.5,
                    px + pw,
                    y + c3_r0_h + 0.5,
                    1.0,
                    t.border,
                );

                let about_row = Rect::new(px, y + c3_r0_h, pw, c3_r1_h);
                let self_mem = state
                    .latest
                    .as_ref()
                    .map(|s| format_mem_into(&mut self.fmt_buf, s.summary.self_private_bytes))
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
                self.painter.fill_rounded_rect(inp_r, 7.0, t.subtle);
                self.painter.stroke_rounded_rect(
                    inp_r,
                    7.0,
                    1.0,
                    if self.rule_input_focused {
                        t.ink
                    } else {
                        t.border
                    },
                );
                self.draw_text_with_caret(
                    &self.rule_input,
                    "进程名 (如 chrome.exe)",
                    Rect::new(inp_r.x + 10.0, inp_r.y, inp_r.w - 20.0, inp_r.h),
                    FontStyle::SmallMono,
                    self.rule_input_focused,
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
                y = ry;
            }
        }
        self.list_content_h = (y + 24.0) - (scroll_body.y - self.scroll_offset);
        self.clamp_list_scroll(scroll_body.h, self.list_content_h);
        self.painter.pop_clip();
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

    pub fn palette_suggestions(&self, state: &AppState) -> Arc<[(String, String, String)]> {
        let mut cache = self.palette_cache.borrow_mut();
        if cache.0 == state.view_rev && cache.1 == self.palette_input {
            return cache.2.clone();
        }
        let q = self.palette_input.trim().to_lowercase();
        let mut items = vec![
            (
                "kill :8080".to_owned(),
                "结束监听指定端口的进程".to_owned(),
                "kill :8080".to_owned(),
            ),
            (
                "lock <path>".to_owned(),
                "查文件被哪个进程锁定占用".to_owned(),
                "lock ".to_owned(),
            ),
            (
                "svc restart <name>".to_owned(),
                "启动 / 停止 / 重启 Windows 服务".to_owned(),
                "svc restart ".to_owned(),
            ),
            (
                "eco <pid|name>".to_owned(),
                "为进程开启效率模式 (EcoQoS)".to_owned(),
                "eco ".to_owned(),
            ),
            (
                "trim <pid|name>".to_owned(),
                "清理进程闲置工作集内存".to_owned(),
                "trim ".to_owned(),
            ),
            (
                "clean mem".to_owned(),
                "温和清理系统内存（工作集 + 低优先级备用列表）".to_owned(),
                "clean mem".to_owned(),
            ),
            (
                "clean mem deep".to_owned(),
                "深度清理系统内存（全量备用列表 + 系统缓存 + 落盘）".to_owned(),
                "clean mem deep".to_owned(),
            ),
            (
                "flush dns".to_owned(),
                "刷新系统 DNS 解析缓存 (DnsFlushResolverCache)".to_owned(),
                "flush dns".to_owned(),
            ),
            (
                "theme dark".to_owned(),
                "切换到深色主题".to_owned(),
                "theme dark".to_owned(),
            ),
            (
                "theme light".to_owned(),
                "切换到浅色主题".to_owned(),
                "theme light".to_owned(),
            ),
            (
                "elevate".to_owned(),
                "以管理员身份重启 Velt".to_owned(),
                "elevate".to_owned(),
            ),
            (
                "tab 进程".to_owned(),
                "跳转到进程列表".to_owned(),
                "tab processes".to_owned(),
            ),
            (
                "tab 性能".to_owned(),
                "跳转到性能与 GPU 监控".to_owned(),
                "tab performance".to_owned(),
            ),
            (
                "tab 服务".to_owned(),
                "跳转到 Windows 服务".to_owned(),
                "tab services".to_owned(),
            ),
            (
                "tab 用户".to_owned(),
                "跳转到用户与会话".to_owned(),
                "tab users".to_owned(),
            ),
            (
                "tab 设置".to_owned(),
                "跳转到设置与自动规则".to_owned(),
                "tab settings".to_owned(),
            ),
        ];
        if let Some(snap) = &state.latest {
            for p in snap.processes.iter().take(40) {
                if p.pid > 4 {
                    items.push((
                        format!("{} (PID {})", p.name, p.pid),
                        "定位到进程专业检查器".to_owned(),
                        format!("pid {}", p.pid),
                    ));
                }
            }
        }
        let suggestions = items
            .into_iter()
            .filter(|(lbl, desc, cmd)| {
                q.is_empty()
                    || lbl.to_lowercase().contains(&q)
                    || desc.to_lowercase().contains(&q)
                    || cmd.to_lowercase().contains(&q)
            })
            .take(8)
            .collect::<Vec<_>>();
        cache.0 = state.view_rev;
        cache.1.clone_from(&self.palette_input);
        cache.2 = suggestions.into();
        cache.2.clone()
    }

    fn draw_command_palette(&mut self, state: &AppState) {
        let t = self.theme;
        let alpha = if self.palette_open && self.palette_progress <= 0.01 {
            1.0
        } else {
            self.palette_progress.clamp(0.0, 1.0)
        };
        let overlay = D2D1_COLOR_F {
            r: 0.06,
            g: 0.09,
            b: 0.16,
            a: 0.28 * alpha,
        };
        self.painter
            .fill_rect(Rect::new(0.0, 0.0, self.width, self.height), overlay);
        self.hit_regions.push(HitRegion {
            rect: Rect::new(0.0, 0.0, self.width, self.height),
            action: UiAction::ClosePalette,
        });

        let suggestions = self.palette_suggestions(state);
        let pw = (self.width - 80.0)
            .clamp(560.0, 660.0)
            .min(self.width - 24.0)
            .max(320.0);
        let hint_h = 28.0;
        let ph = 64.0 + (suggestions.len().max(1) as f32) * 34.0 + 8.0 + hint_h;
        let slide_y = ((1.0 - alpha) * 10.0).round();
        let card = Rect::new(((self.width - pw) * 0.5).round(), 88.0 - slide_y, pw, ph);

        self.painter.draw_shadow_rounded_rect(card, 12.0, alpha);
        self.painter
            .fill_rounded_rect(card, 12.0, fade_color(t.surface, alpha));
        self.painter
            .stroke_rounded_rect(card, 12.0, 1.0, fade_color(t.border_strong, alpha));
        self.hit_regions.push(HitRegion {
            rect: card,
            action: UiAction::None,
        });

        let inp = Rect::new(card.x + 14.0, card.y + 14.0, pw - 28.0, 36.0);
        self.text_input_rects.push(inp);
        self.painter.fill_rounded_rect(inp, 8.0, t.subtle);
        self.painter
            .stroke_rounded_rect(inp, 8.0, 1.0, t.border_strong);
        let has_palette_input = !self.palette_input.is_empty();
        let palette_right_pad = if has_palette_input { 36.0 } else { 58.0 };
        self.draw_text_with_caret(
            &self.palette_input,
            "输入指令 (kill :8080 / eco / trim / svc / theme) 或搜索进程...",
            Rect::new(
                inp.x + 12.0,
                inp.y,
                (inp.w - 12.0 - palette_right_pad).max(0.0),
                inp.h,
            ),
            FontStyle::SmallMono,
            true,
            1.0,
        );
        if has_palette_input {
            let clear_r = Rect::new(inp.x + inp.w - 30.0, inp.y + 7.0, 22.0, 22.0);
            let clear_hovered = clear_r.contains(self.hover_pos.0, self.hover_pos.1);
            if clear_hovered {
                self.painter.fill_rounded_rect(
                    clear_r,
                    5.0,
                    if self.mouse_down { t.selected } else { t.hover },
                );
            }
            self.painter.draw_text(
                "×",
                clear_r,
                FontStyle::BodyMedium,
                TextAlign::Center,
                if clear_hovered { t.text_1 } else { t.text_3 },
            );
            self.hit_regions.push(HitRegion {
                rect: clear_r,
                action: UiAction::ClearPaletteInput,
            });
        } else {
            self.painter.draw_text(
                "Esc",
                Rect::new(inp.x + inp.w - 46.0, inp.y, 36.0, inp.h),
                FontStyle::SmallMono,
                TextAlign::Right,
                t.text_3,
            );
        }

        let mut sy = card.y + 60.0;
        let sel = self
            .palette_selected
            .min(suggestions.len().saturating_sub(1));
        for (idx, (lbl, desc, _)) in suggestions.iter().enumerate() {
            let sr = Rect::new(card.x + 10.0, sy, pw - 20.0, 32.0);
            let hovered = sr.contains(self.hover_pos.0, self.hover_pos.1);
            let pressed = hovered && self.mouse_down;
            let active = idx == sel;
            if pressed || active {
                self.painter.fill_rounded_rect(sr, 7.0, t.selected);
            } else if hovered {
                self.painter.fill_rounded_rect(sr, 7.0, t.hover);
            }
            let lbl_w = (sr.w * 0.52).round();
            self.painter.draw_text(
                lbl,
                Rect::new(sr.x + 12.0, sr.y, lbl_w, sr.h),
                FontStyle::SmallMono,
                TextAlign::Left,
                t.text_1,
            );
            self.painter.draw_text(
                desc,
                Rect::new(sr.x + lbl_w + 8.0, sr.y, sr.w - lbl_w - 20.0, sr.h),
                FontStyle::Small,
                TextAlign::Right,
                if hovered || active {
                    t.text_2
                } else {
                    t.text_3
                },
            );
            self.hit_regions.push(HitRegion {
                rect: sr,
                action: UiAction::ExecutePaletteIdx(idx),
            });
            sy += 34.0;
        }

        let hint_y = card.y + card.h - hint_h;
        let div_y = hint_y.round() + 0.5;
        self.painter.draw_line(
            card.x + 12.0,
            div_y,
            card.x + card.w - 12.0,
            div_y,
            1.0,
            t.border,
        );
        self.painter.draw_text(
            "↑↓ 选择  ·  Enter 执行  ·  Esc 关闭",
            Rect::new(card.x + 14.0, hint_y, card.w - 28.0, hint_h),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
    }

    fn draw_run_modal(&mut self) {
        let t = self.theme;
        let alpha = self.modal_progress.clamp(0.0, 1.0);
        let overlay = D2D1_COLOR_F {
            r: 0.06,
            g: 0.09,
            b: 0.16,
            a: 0.28 * alpha,
        };
        self.painter
            .fill_rect(Rect::new(0.0, 0.0, self.width, self.height), overlay);
        if self.run_modal_open {
            self.hit_regions.push(HitRegion {
                rect: Rect::new(0.0, 0.0, self.width, self.height),
                action: UiAction::CloseRunModal,
            });
        }

        let mw = 400.0;
        let mh = 196.0;
        let y_off = (1.0 - alpha) * 10.0;
        let card = Rect::new(
            (self.width - mw) * 0.5,
            (self.height - mh) * 0.5 + y_off,
            mw,
            mh,
        );
        self.painter.draw_shadow_rounded_rect(card, 12.0, alpha);
        self.painter
            .fill_rounded_rect(card, 12.0, fade_color(t.surface, alpha));
        self.painter
            .stroke_rounded_rect(card, 12.0, 1.0, fade_color(t.border_strong, alpha));
        if self.run_modal_open {
            self.hit_regions.push(HitRegion {
                rect: card,
                action: UiAction::None,
            });
        }

        let px = card.x + 18.0;
        let pw = card.w - 36.0;
        self.painter.draw_text(
            "运行新任务",
            Rect::new(px, card.y + 16.0, pw, 22.0),
            FontStyle::Brand,
            TextAlign::Left,
            fade_color(t.text_1, alpha),
        );
        self.painter.draw_text(
            "输入程序、文件夹、文档或命令名称，Velt 将为你打开它。",
            Rect::new(px, card.y + 40.0, pw, 16.0),
            FontStyle::Small,
            TextAlign::Left,
            fade_color(t.text_3, alpha),
        );

        let inp = Rect::new(px, card.y + 68.0, pw, 34.0);
        self.painter
            .fill_rounded_rect(inp, 8.0, fade_color(t.subtle, alpha));
        self.painter.stroke_rounded_rect(
            inp,
            8.0,
            1.0,
            fade_color(
                if self.run_input_focused {
                    t.ink
                } else {
                    t.border_strong
                },
                alpha,
            ),
        );
        self.draw_text_with_caret(
            &self.run_input,
            "例如: cmd.exe, wt, powershell",
            Rect::new(inp.x + 10.0, inp.y, inp.w - 20.0, inp.h),
            FontStyle::Mono,
            self.run_input_focused,
            alpha,
        );
        self.hit_regions.push(HitRegion {
            rect: inp,
            action: UiAction::FocusRunInput,
        });
        self.text_input_rects.push(inp);

        let chk_row = Rect::new(px, card.y + 114.0, 200.0, 22.0);
        let chk_hovered = chk_row.contains(self.hover_pos.0, self.hover_pos.1);
        let chk_pressed = chk_hovered && self.mouse_down;
        if chk_pressed {
            self.painter.fill_rounded_rect(
                Rect::new(
                    chk_row.x - 4.0,
                    chk_row.y - 1.0,
                    chk_row.w + 8.0,
                    chk_row.h + 2.0,
                ),
                6.0,
                fade_color(t.selected, alpha),
            );
        } else if chk_hovered {
            self.painter.fill_rounded_rect(
                Rect::new(
                    chk_row.x - 4.0,
                    chk_row.y - 1.0,
                    chk_row.w + 8.0,
                    chk_row.h + 2.0,
                ),
                6.0,
                fade_color(t.hover, alpha),
            );
        }
        let chk_box = Rect::new(px, card.y + 117.0, 15.0, 15.0);
        self.painter.fill_rounded_rect(
            chk_box,
            4.0,
            fade_color(if self.run_as_admin { t.ink } else { t.subtle }, alpha),
        );
        self.painter.stroke_rounded_rect(
            chk_box,
            4.0,
            1.0,
            fade_color(
                if chk_hovered || self.run_as_admin {
                    t.ink
                } else {
                    t.border_strong
                },
                alpha,
            ),
        );
        if self.run_as_admin {
            self.painter.draw_text(
                "✓",
                chk_box,
                FontStyle::Small,
                TextAlign::Center,
                fade_color(t.ink_inv, alpha),
            );
        }
        self.painter.draw_text(
            "以管理员权限运行此任务",
            Rect::new(px + 22.0, card.y + 114.0, 178.0, 22.0),
            FontStyle::Small,
            TextAlign::Left,
            fade_color(if chk_hovered { t.text_1 } else { t.text_2 }, alpha),
        );
        self.hit_regions.push(HitRegion {
            rect: chk_row,
            action: UiAction::ToggleRunAsAdmin,
        });

        let cancel_r = Rect::new(card.x + card.w - 18.0 - 132.0, card.y + 148.0, 62.0, 30.0);
        let ok_r = Rect::new(card.x + card.w - 18.0 - 62.0, card.y + 148.0, 62.0, 30.0);
        self.draw_outline_btn_inner(
            cancel_r,
            "取消",
            false,
            false,
            if self.run_modal_open {
                UiAction::CloseRunModal
            } else {
                UiAction::None
            },
            self.run_modal_open,
            alpha,
            FontStyle::Small,
        );
        self.draw_primary_btn_inner(
            ok_r,
            "确定",
            if self.run_modal_open {
                UiAction::SubmitRunModal
            } else {
                UiAction::None
            },
            self.run_modal_open,
            alpha,
        );
    }

    fn draw_wait_chain_modal(&mut self) {
        let Some(report) = self.wait_chain_modal.as_ref() else {
            return;
        };
        let t = self.theme;
        let overlay = D2D1_COLOR_F {
            r: 0.06,
            g: 0.09,
            b: 0.16,
            a: 0.28,
        };
        self.painter
            .fill_rect(Rect::new(0.0, 0.0, self.width, self.height), overlay);
        self.hit_regions.push(HitRegion {
            rect: Rect::new(0.0, 0.0, self.width, self.height),
            action: UiAction::CloseWaitChainModal,
        });

        let mw = 460.0;
        let mh = 340.0;
        let card = Rect::new((self.width - mw) * 0.5, (self.height - mh) * 0.5, mw, mh);
        self.painter.draw_shadow_rounded_rect(card, 12.0, 1.0);
        self.painter.fill_rounded_rect(card, 12.0, t.surface);
        self.painter
            .stroke_rounded_rect(card, 12.0, 1.0, t.border_strong);
        self.hit_regions.push(HitRegion {
            rect: card,
            action: UiAction::None,
        });

        let px = card.x + 18.0;
        let pw = card.w - 36.0;
        self.painter.draw_text(
            format_text(
                &mut self.fmt_buf,
                format_args!("线程等待链分析 · PID {}", report.pid),
            ),
            Rect::new(px, card.y + 16.0, pw, 22.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            &report.summary,
            Rect::new(px, card.y + 42.0, pw, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            if report.is_deadlock {
                t.danger
            } else {
                t.text_2
            },
        );

        let mut ny = card.y + 72.0;
        let max_y = card.y + card.h - 54.0;
        if report.nodes.is_empty() {
            self.painter.draw_text(
                "所有被检线程均运行正常，未发现阻塞锁链。",
                Rect::new(px, ny + 40.0, pw, 24.0),
                FontStyle::Small,
                TextAlign::Center,
                t.text_3,
            );
        } else {
            for node in &report.nodes {
                if ny + 28.0 > max_y {
                    break;
                }
                let nr = Rect::new(px, ny, pw, 26.0);
                self.painter.fill_rounded_rect(nr, 6.0, t.subtle);
                self.painter.draw_text(
                    format_text(
                        &mut self.fmt_buf,
                        format_args!("TID {} · {}", node.tid, node.object_type),
                    ),
                    Rect::new(nr.x + 10.0, nr.y, pw * 0.55, nr.h),
                    FontStyle::SmallMono,
                    TextAlign::Left,
                    t.text_1,
                );
                self.painter.draw_text(
                    if node.is_deadlock {
                        "死锁环"
                    } else {
                        node.object_status
                    },
                    Rect::new(nr.x + pw * 0.55, nr.y, pw * 0.45 - 10.0, nr.h),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    if node.is_deadlock { t.danger } else { t.text_3 },
                );
                ny += 30.0;
            }
        }

        let close_r = Rect::new(
            card.x + card.w - 18.0 - 72.0,
            card.y + card.h - 44.0,
            72.0,
            28.0,
        );
        self.draw_outline_btn_inner(
            close_r,
            "关闭",
            false,
            false,
            UiAction::CloseWaitChainModal,
            true,
            1.0,
            FontStyle::Small,
        );
    }

    fn draw_close_modal(&mut self) {
        let t = self.theme;
        let overlay = D2D1_COLOR_F {
            r: 0.06,
            g: 0.09,
            b: 0.16,
            a: 0.34,
        };
        self.painter
            .fill_rect(Rect::new(0.0, 0.0, self.width, self.height), overlay);
        self.hit_regions.push(HitRegion {
            rect: Rect::new(0.0, 0.0, self.width, self.height),
            action: UiAction::CloseModalCancel,
        });

        let mw = 420.0;
        let mh = 186.0;
        let card = Rect::new((self.width - mw) * 0.5, (self.height - mh) * 0.5, mw, mh);
        self.painter.draw_shadow_rounded_rect(card, 12.0, 1.0);
        self.painter.fill_rounded_rect(card, 12.0, t.surface);
        self.painter
            .stroke_rounded_rect(card, 12.0, 1.0, t.border_strong);
        self.hit_regions.push(HitRegion {
            rect: card,
            action: UiAction::None,
        });

        let px = card.x + 20.0;
        let pw = card.w - 40.0;
        self.painter.draw_text(
            "关闭 Velt",
            Rect::new(px, card.y + 18.0, pw, 22.0),
            FontStyle::Brand,
            TextAlign::Left,
            t.text_1,
        );
        self.painter.draw_text(
            "点击关闭按钮时，你希望如何处理？",
            Rect::new(px, card.y + 44.0, pw, 18.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_2,
        );

        let chk_row = Rect::new(px, card.y + 80.0, 232.0, 24.0);
        let chk_hovered = chk_row.contains(self.hover_pos.0, self.hover_pos.1);
        let chk_pressed = chk_hovered && self.mouse_down;
        if chk_pressed {
            self.painter.fill_rounded_rect(
                Rect::new(
                    chk_row.x - 4.0,
                    chk_row.y - 1.0,
                    chk_row.w + 8.0,
                    chk_row.h + 2.0,
                ),
                6.0,
                t.selected,
            );
        } else if chk_hovered {
            self.painter.fill_rounded_rect(
                Rect::new(
                    chk_row.x - 4.0,
                    chk_row.y - 1.0,
                    chk_row.w + 8.0,
                    chk_row.h + 2.0,
                ),
                6.0,
                t.hover,
            );
        }
        let chk_box = Rect::new(px, card.y + 84.5, 15.0, 15.0);
        self.painter.fill_rounded_rect(
            chk_box,
            4.0,
            if self.close_modal_remember {
                t.accent
            } else {
                t.subtle
            },
        );
        self.painter.stroke_rounded_rect(
            chk_box,
            4.0,
            1.0,
            if chk_hovered || self.close_modal_remember {
                t.accent
            } else {
                t.border_strong
            },
        );
        if self.close_modal_remember {
            self.painter.draw_text(
                "✓",
                chk_box,
                FontStyle::Small,
                TextAlign::Center,
                t.accent_inv,
            );
        }
        self.painter.draw_text(
            "记住我的选择，之后不再询问",
            Rect::new(px + 22.0, card.y + 80.0, 208.0, 24.0),
            FontStyle::Small,
            TextAlign::Left,
            if chk_hovered { t.text_1 } else { t.text_2 },
        );
        self.hit_regions.push(HitRegion {
            rect: chk_row,
            action: UiAction::CloseModalToggleRemember,
        });

        let btn_y = card.y + card.h - 18.0 - 32.0;
        let cancel_r = Rect::new(card.x + card.w - 20.0 - 68.0, btn_y, 68.0, 32.0);
        let exit_r = Rect::new(cancel_r.x - 8.0 - 88.0, btn_y, 88.0, 32.0);
        let min_r = Rect::new(exit_r.x - 8.0 - 108.0, btn_y, 108.0, 32.0);

        self.draw_primary_btn_inner(
            min_r,
            "最小化到托盘",
            UiAction::CloseModalMinimizeToTray,
            true,
            1.0,
        );
        self.draw_outline_btn_inner(
            exit_r,
            "直接退出",
            false,
            true,
            UiAction::CloseModalExit,
            true,
            1.0,
            FontStyle::Small,
        );
        self.draw_outline_btn_inner(
            cancel_r,
            "取消",
            false,
            false,
            UiAction::CloseModalCancel,
            true,
            1.0,
            FontStyle::Small,
        );
    }

    fn draw_context_menu(&mut self) {
        let t = self.theme;
        let alpha = self.menu_progress.clamp(0.0, 1.0);
        let sep_count = self
            .context_menu
            .items
            .iter()
            .filter(|i| i.separator_before)
            .count();
        let has_title = !self.context_menu.title.is_empty();
        let header_h = if has_title { 28.0 } else { 0.0 };
        let full_h = 12.0
            + header_h
            + self.context_menu.items.len() as f32 * MENU_ITEM_H
            + sep_count as f32 * 7.0;
        let max_h = (self.height - 16.0).max(120.0);
        let menu_h = full_h.min(max_h);
        if full_h <= max_h {
            self.context_menu_scroll = 0.0;
        } else {
            self.context_menu_scroll = self.context_menu_scroll.clamp(0.0, full_h - max_h);
        }
        let mx = self
            .context_menu
            .x
            .min(self.width - MENU_W - 8.0)
            .max(8.0)
            .round();
        let my = (self.context_menu.y.min(self.height - menu_h - 8.0).max(8.0)
            + (1.0 - alpha) * 4.0)
            .round();

        // Catch clicks outside menu to close it cleanly.
        self.hit_regions.push(HitRegion {
            rect: Rect::new(0.0, 0.0, self.width, self.height),
            action: UiAction::CloseContextMenu,
        });

        let menu_r = Rect::new(mx, my, MENU_W, menu_h);
        self.painter.draw_shadow_rounded_rect(menu_r, 9.0, alpha);
        self.painter
            .fill_rounded_rect(menu_r, 9.0, fade_color(t.surface, alpha));
        self.painter
            .stroke_rounded_rect(menu_r, 9.0, 1.0, fade_color(t.border_strong, alpha));
        self.hit_regions.push(HitRegion {
            rect: menu_r,
            action: UiAction::None,
        });

        let mut iy = my + 6.0;
        if has_title {
            self.painter.draw_text(
                &self.context_menu.title,
                Rect::new(mx + 14.0, my + 4.0, MENU_W - 28.0, 22.0),
                FontStyle::SmallMono,
                TextAlign::Left,
                fade_color(t.text_3, alpha),
            );
            let div_y = (my + 28.0).round() + 0.5;
            self.painter.draw_line(
                mx + 8.0,
                div_y,
                mx + MENU_W - 8.0,
                div_y,
                1.0,
                fade_color(t.border, alpha),
            );
            iy = my + 32.0;
        }
        let items_clip = Rect::new(mx, iy, MENU_W, (menu_r.y + menu_r.h - 6.0 - iy).max(1.0));
        let hit_start = self.hit_regions.len();
        self.painter.push_clip(items_clip);
        iy -= self.context_menu_scroll;
        for item in &self.context_menu.items {
            if item.separator_before {
                let sy = (iy + 3.0).round() + 0.5;
                self.painter.draw_line(
                    mx + 8.0,
                    sy,
                    mx + MENU_W - 8.0,
                    sy,
                    1.0,
                    fade_color(t.border, alpha),
                );
                iy += 7.0;
            }
            let ir = Rect::new(mx + 5.0, iy, MENU_W - 10.0, MENU_ITEM_H);
            let hovered = item.enabled
                && items_clip.contains(self.hover_pos.0, self.hover_pos.1)
                && ir.contains(self.hover_pos.0, self.hover_pos.1);
            let pressed = hovered && self.mouse_down;
            if pressed {
                let bg = if item.danger {
                    D2D1_COLOR_F {
                        r: 0.86,
                        g: 0.15,
                        b: 0.15,
                        a: 0.22 * alpha,
                    }
                } else {
                    fade_color(t.selected, alpha)
                };
                self.painter.fill_rounded_rect(ir, 6.0, bg);
            } else if hovered {
                let bg = if item.danger {
                    D2D1_COLOR_F {
                        r: 0.86,
                        g: 0.15,
                        b: 0.15,
                        a: 0.12 * alpha,
                    }
                } else {
                    fade_color(t.hover, alpha)
                };
                self.painter.fill_rounded_rect(ir, 6.0, bg);
            }
            let fg = if !item.enabled {
                t.text_3
            } else if item.danger {
                t.danger
            } else {
                t.text_1
            };
            self.painter.draw_text(
                item.label,
                Rect::new(ir.x + 10.0, ir.y, ir.w - 48.0, ir.h),
                FontStyle::Small,
                TextAlign::Left,
                fade_color(fg, alpha),
            );
            if !item.hint.is_empty() {
                self.painter.draw_text(
                    item.hint,
                    Rect::new(ir.x + ir.w - 46.0, ir.y, 36.0, ir.h),
                    FontStyle::SmallMono,
                    TextAlign::Right,
                    fade_color(t.text_3, alpha),
                );
            }
            if item.enabled {
                self.hit_regions.push(HitRegion {
                    rect: ir,
                    action: item.action.clone(),
                });
            }
            iy += MENU_ITEM_H;
        }
        self.painter.pop_clip();
        let dbl_len = self.dbl_regions.len();
        let rc_len = self.rclick_regions.len();
        self.clip_regions_since(hit_start, dbl_len, rc_len, items_clip);
    }

    fn setting_seg_is_stacked(row_w: f32, seg_w: f32, min_text_w: f32) -> bool {
        row_w - 32.0 - seg_w - 16.0 < min_text_w
    }

    fn setting_seg_row_h(row_w: f32, seg_w: f32, min_text_w: f32) -> f32 {
        if Self::setting_seg_is_stacked(row_w, seg_w, min_text_w) {
            88.0
        } else {
            58.0
        }
    }

    fn accent_pills_row_h(row_w: f32) -> f32 {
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

    fn draw_accent_pills_row(&mut self, row: Rect) {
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

    fn draw_setting_row_seg(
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

    fn draw_setting_row_switch(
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

    fn draw_pill_switch(&mut self, sw_r: Rect, on: bool, action: UiAction) {
        let t = self.theme;
        let pos = if self.active_tab == ActiveTab::Settings
            && self.switch_counter < self.switch_anim.len()
        {
            let idx = self.switch_counter;
            self.switch_counter += 1;
            let target = if on { 1.0 } else { 0.0 };
            self.switch_targets[idx] = target;
            if !self.switch_init[idx] {
                self.switch_init[idx] = true;
                self.switch_anim[idx] = target;
            }
            self.switch_anim[idx].clamp(0.0, 1.0)
        } else if on {
            1.0
        } else {
            0.0
        };
        let track_col = lerp_color(t.border_strong, t.accent, pos);
        let knob_col = lerp_color(t.ink_inv, t.accent_inv, pos);
        self.painter.fill_rounded_rect(sw_r, 9.0, track_col);
        let knob_x = sw_r.x + 9.0 + 14.0 * pos;
        self.painter
            .fill_circle(knob_x, sw_r.y + 9.0, 7.0, knob_col);
        self.hit_regions.push(HitRegion { rect: sw_r, action });
    }

    fn draw_mini_badge(&self, rect: Rect, text: &str) {
        let t = self.theme;
        self.painter
            .stroke_rounded_rect(rect, 5.0, 1.0, t.border_strong);
        self.painter.draw_text(
            text,
            rect,
            FontStyle::SmallMono,
            TextAlign::Center,
            t.text_2,
        );
    }

    fn draw_outline_btn(
        &mut self,
        rect: Rect,
        label: &str,
        active: bool,
        danger: bool,
        action: UiAction,
    ) {
        self.draw_outline_btn_inner(
            rect,
            label,
            active,
            danger,
            action,
            !self.any_overlay_open(),
            1.0,
            FontStyle::Small,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_outline_btn_inner(
        &mut self,
        rect: Rect,
        label: &str,
        active: bool,
        danger: bool,
        action: UiAction,
        allow_hover: bool,
        alpha: f32,
        font: FontStyle,
    ) {
        let t = self.theme;
        let hovered = allow_hover && rect.contains(self.hover_pos.0, self.hover_pos.1);
        let pressed = hovered && self.mouse_down;
        if pressed {
            self.painter
                .fill_rounded_rect(rect, 6.0, fade_color(t.selected, alpha));
        } else if active {
            self.painter
                .fill_rounded_rect(rect, 6.0, fade_color(t.accent_soft, alpha));
        } else if hovered {
            self.painter
                .fill_rounded_rect(rect, 6.0, fade_color(t.hover, alpha));
        }
        self.painter.stroke_rounded_rect(
            rect,
            6.0,
            1.0,
            fade_color(
                if active || hovered {
                    t.accent
                } else {
                    t.border_strong
                },
                alpha,
            ),
        );
        self.painter.draw_text(
            label,
            rect,
            font,
            TextAlign::Center,
            fade_color(
                if danger && hovered {
                    t.danger
                } else if active || hovered {
                    t.text_1
                } else {
                    t.text_2
                },
                alpha,
            ),
        );
        self.hit_regions.push(HitRegion { rect, action });
    }

    fn draw_primary_btn(&mut self, rect: Rect, label: &str, action: UiAction) {
        self.draw_primary_btn_inner(rect, label, action, !self.any_overlay_open(), 1.0);
    }

    fn draw_primary_btn_inner(
        &mut self,
        rect: Rect,
        label: &str,
        action: UiAction,
        allow_hover: bool,
        alpha: f32,
    ) {
        let t = self.theme;
        let hovered = allow_hover && rect.contains(self.hover_pos.0, self.hover_pos.1);
        let mut bg = t.accent;
        if hovered && self.mouse_down {
            bg.a = 0.72 * alpha;
        } else if hovered {
            bg.a = 0.86 * alpha;
        } else {
            bg.a *= alpha;
        }
        self.painter.fill_rounded_rect(rect, 6.0, bg);
        self.painter.draw_text(
            label,
            rect,
            FontStyle::Small,
            TextAlign::Center,
            fade_color(t.accent_inv, alpha),
        );
        self.hit_regions.push(HitRegion { rect, action });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_segmented_two(
        &mut self,
        track_r: Rect,
        first_w: f32,
        first_label: &str,
        second_label: &str,
        first_active: bool,
        anim_t: f32,
        first_action: UiAction,
        second_action: UiAction,
    ) {
        let t = self.theme;
        let pad = 3.0;
        let gap = 2.0;
        let seg_h = (track_r.h - pad * 2.0).round();
        let seg1_r = Rect::new(
            (track_r.x + pad).round(),
            (track_r.y + pad).round(),
            first_w.round(),
            seg_h,
        );
        let seg2_w = (track_r.w - pad * 2.0 - first_w - gap).max(20.0).round();
        let seg2_r = Rect::new(
            (seg1_r.x + seg1_r.w + gap).round(),
            (track_r.y + pad).round(),
            seg2_w,
            seg_h,
        );

        self.painter.fill_rounded_rect(track_r, 7.0, t.track);
        self.painter
            .stroke_rounded_rect(track_r, 7.0, 1.0, t.border);

        let clamped = anim_t.clamp(0.0, 1.0);
        let thumb_r = Rect::new(
            (seg1_r.x + (seg2_r.x - seg1_r.x) * clamped).round(),
            seg1_r.y,
            (seg1_r.w + (seg2_r.w - seg1_r.w) * clamped).round(),
            seg_h,
        );

        for (seg_r, active) in [(seg1_r, first_active), (seg2_r, !first_active)] {
            let hovered = !self.run_modal_open
                && !self.context_menu.open
                && seg_r.contains(self.hover_pos.0, self.hover_pos.1);
            if !active && hovered {
                self.painter.fill_rounded_rect(seg_r, 5.0, t.hover);
            }
        }

        self.painter.fill_rounded_rect(thumb_r, 5.0, t.surface);
        self.painter
            .stroke_rounded_rect(thumb_r, 5.0, 1.0, t.border);

        for (seg_r, label, active, action) in [
            (seg1_r, first_label, first_active, first_action),
            (seg2_r, second_label, !first_active, second_action),
        ] {
            self.painter.draw_text(
                label,
                seg_r,
                FontStyle::Small,
                TextAlign::Center,
                if active { t.text_1 } else { t.text_2 },
            );
            self.hit_regions.push(HitRegion {
                rect: seg_r,
                action,
            });
        }
    }

    fn draw_kv(&self, r: Rect, k: &str, v: &str, mono: bool) {
        let t = self.theme;
        self.painter.draw_text(
            k,
            Rect::new(r.x, r.y, r.w, 14.0),
            FontStyle::Small,
            TextAlign::Left,
            t.text_3,
        );
        self.painter.draw_text(
            v,
            Rect::new(r.x, r.y + 16.0, r.w - 4.0, 18.0),
            if mono {
                FontStyle::SmallMono
            } else {
                FontStyle::Small
            },
            TextAlign::Left,
            t.text_1,
        );
    }
}

fn step_toward(val: &mut f32, target: f32, factor: f32) -> bool {
    if (*val - target).abs() <= 0.005 {
        *val = target;
        false
    } else {
        *val += (target - *val) * factor;
        true
    }
}

fn step_toward_px(val: &mut f32, target: f32, factor: f32) -> bool {
    if (*val - target).abs() <= 0.15 {
        *val = target;
        false
    } else {
        *val += (target - *val) * factor;
        true
    }
}

fn fade_color(mut c: D2D1_COLOR_F, alpha: f32) -> D2D1_COLOR_F {
    c.a *= alpha;
    c
}

fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let k = t.clamp(0.0, 1.0);
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * k,
        g: a.g + (b.g - a.g) * k,
        b: a.b + (b.b - a.b) * k,
        a: a.a + (b.a - a.a) * k,
    }
}

fn format_text<'a>(buf: &'a mut String, args: fmt::Arguments<'_>) -> &'a str {
    buf.clear();
    let _ = buf.write_fmt(args);
    buf
}

#[derive(Debug, Clone, Copy)]
struct GpuPerfLayout {
    chart_r: Rect,
    engines_r: Rect,
    stats_y: f32,
}

fn layout_gpu_perf_regions(right_r: Rect, px: f32, pw: f32) -> GpuPerfLayout {
    let chart_y = right_r.y + 78.0;
    let engine_h = 44.0;
    let gap_above_engines = 12.0;
    let gap_below_engines = 14.0;
    let stat_h = 58.0;
    let bottom_pad = 16.0;
    let reserved = 78.0 + gap_above_engines + engine_h + gap_below_engines + stat_h + bottom_pad;
    let chart_h = (right_r.h - reserved).clamp(110.0, 290.0);
    let chart_r = Rect::new(px, chart_y, pw, chart_h);
    let engines_r = Rect::new(px, chart_r.y + chart_r.h + gap_above_engines, pw, engine_h);
    let stats_y = engines_r.y + engines_r.h + gap_below_engines;
    GpuPerfLayout {
        chart_r,
        engines_r,
        stats_y,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct NameCellLayout {
    primary_rect_w: f32,
    tag_rect: Option<(f32, f32)>,
    tag_text_rect: Option<(f32, f32)>,
    secondary_rect: Option<(f32, f32)>,
}

fn layout_name_cell_segments(
    label_x: f32,
    label_w: f32,
    primary_w: f32,
    tag_w: Option<f32>,
    has_secondary: bool,
) -> NameCellLayout {
    let label_w = label_w.max(0.0);
    let primary_rect_w = primary_w.max(0.0).min(label_w);
    let right_edge = label_x + label_w;
    let mut cursor = label_x + primary_rect_w;

    let mut tag_rect = None;
    let mut tag_text_rect = None;
    if let Some(tw) = tag_w {
        let tag_x = cursor + 6.0;
        let avail = (right_edge - tag_x).max(0.0);
        if avail > 24.0 {
            let pill_w = (tw.max(0.0) + 10.0).min(avail);
            tag_rect = Some((tag_x, pill_w));
            let text_w = (pill_w - 10.0).max(0.0);
            if text_w > 4.0 {
                tag_text_rect = Some((tag_x + 5.0, text_w));
            }
            cursor = tag_x + pill_w;
        }
    }

    let secondary_rect = if has_secondary {
        let sec_x = cursor + 8.0;
        let sec_w = (right_edge - sec_x).max(0.0);
        (sec_w > 34.0).then_some((sec_x, sec_w))
    } else {
        None
    };

    NameCellLayout {
        primary_rect_w,
        tag_rect,
        tag_text_rect,
        secondary_rect,
    }
}

fn sidebar_icon_rect(btn: Rect, font_scale: f32) -> Rect {
    let side = (16.0 * font_scale.clamp(0.9, 1.2)).round();
    let x = btn.x + 12.0;
    let y = (btn.y + (btn.h - side) * 0.5).round();
    Rect::new(x, y, side, side)
}

fn format_mem_into(buf: &mut String, bytes: u64) -> &str {
    buf.clear();
    write_mem(buf, bytes);
    buf
}

fn write_mem(buf: &mut String, bytes: u64) {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        let _ = write!(buf, "{:.2} GB", mb / 1024.0);
    } else if mb >= 50.0 {
        let _ = write!(buf, "{mb:.0} MB");
    } else {
        let _ = write!(buf, "{mb:.1} MB");
    }
}

fn format_mem(bytes: u64) -> String {
    let mut buf = String::new();
    format_mem_into(&mut buf, bytes);
    buf
}

fn format_link_speed_into(buf: &mut String, bps: u64) -> &str {
    buf.clear();
    if bps == 0 {
        buf.push('—');
    } else if bps >= 1_000_000_000 {
        let gbps = bps as f64 / 1_000_000_000.0;
        if (gbps - gbps.round()).abs() < 0.05 {
            let _ = write!(buf, "{:.0} Gbps", gbps.round());
        } else {
            let _ = write!(buf, "{gbps:.1} Gbps");
        }
    } else if bps >= 1_000_000 {
        let _ = write!(buf, "{:.0} Mbps", bps as f64 / 1_000_000.0);
    } else {
        let _ = write!(buf, "{:.0} Kbps", bps as f64 / 1_000.0);
    }
    buf
}

fn format_link_speed(bps: u64) -> String {
    let mut buf = String::new();
    format_link_speed_into(&mut buf, bps);
    buf
}

fn write_net_rate(buf: &mut String, bps: u64) {
    if bps >= 1024 * 1024 {
        let _ = write!(buf, "{:.2} MB/s", bps as f64 / (1024.0 * 1024.0));
    } else if bps >= 1024 {
        let _ = write!(buf, "{:.0} KB/s", bps as f64 / 1024.0);
    } else {
        let _ = write!(buf, "{bps} B/s");
    }
}

fn network_chart_max(peak_mb_per_sec: f32) -> f32 {
    (peak_mb_per_sec * 1.2).max(0.5)
}

fn format_net_pair_into(buf: &mut String, rx_bps: u64, tx_bps: u64) -> &str {
    buf.clear();
    buf.push('↓');
    buf.push(' ');
    write_net_rate(buf, rx_bps);
    buf.push_str("  ↑ ");
    write_net_rate(buf, tx_bps);
    buf
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours:02}h")
    } else {
        format!("{hours:02}h {mins:02}m")
    }
}

pub fn extract_exe_from_cmd(cmd: &str) -> String {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return rest[..end].to_owned();
    }
    trimmed
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_chart_floor_is_half_a_megabyte_per_second() {
        for peak in [0.0, 0.01, 0.125, 0.25, 0.4] {
            assert_eq!(network_chart_max(peak), 0.5);
        }
        for peak in [0.5, 1.0, 12.5, 1250.0] {
            let max = network_chart_max(peak);
            assert!((max - peak * 1.2).abs() < 0.001);
            assert!(max > peak);
        }
        assert_eq!(0.125 / network_chart_max(0.125), 0.25);
    }
    use std::sync::Arc;

    #[test]
    fn history_hover_and_toast_hold_only_repaint_changed_pixels() -> windows_core::Result<()> {
        let mut ui = VeltUi::new(96)?;
        let state = AppState::new();
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::History;
        ui.history_plot = Rect::new(400.0, 100.0, 600.0, 200.0);
        ui.history_points = (0..10)
            .map(|i| HistoryPoint {
                timestamp_secs: i,
                cpu_percent: 0.0,
                memory_percent: 0.0,
                disk_kbps: 0,
                net_kbps: 0,
                top_processes: Default::default(),
            })
            .collect::<Vec<_>>()
            .into();
        assert!(ui.update_hover(410.0, 110.0));
        assert!(!ui.update_hover(411.0, 111.0));
        assert!(ui.update_hover(480.0, 111.0));
        assert!(ui.update_hover(100.0, 111.0));
        assert!(!ui.update_hover(101.0, 111.0));
        ui.nav_indicator_y = Some(ui.target_nav_indicator_y());
        ui.show_toast("保持显示");
        assert_eq!(ui.tick_animations(&state), (true, false));
        ui.toast_hold_ticks = 0;
        assert_eq!(ui.tick_animations(&state), (true, true));
        Ok(())
    }

    #[test]
    fn history_series_are_reused_and_replaced_when_same_length_data_changes()
    -> windows_core::Result<()> {
        let mut ui = VeltUi::new(96)?;
        ui.set_active_tab(ActiveTab::Performance);
        ui.active_metric = PerfMetric::History;
        let point = |cpu| HistoryPoint {
            timestamp_secs: now_unix_secs(),
            cpu_percent: cpu,
            memory_percent: 42.0,
            disk_kbps: 2048,
            net_kbps: 1024,
            top_processes: Default::default(),
        };
        ui.set_history(vec![point(10.0), point(20.0)].into());
        let rect = Rect::new(400.0, 44.0, 800.0, 700.0);
        ui.draw_history_panel(rect, 426.0, 748.0);
        let revision = ui.history_revision;
        let storage = ui.history_cpu.as_ptr();
        ui.draw_history_panel(rect, 426.0, 748.0);
        assert_eq!(ui.history_revision, revision);
        assert_eq!(ui.history_cpu.as_ptr(), storage);
        ui.set_history(vec![point(30.0), point(40.0)].into());
        ui.draw_history_panel(rect, 426.0, 748.0);
        assert_ne!(ui.history_revision, revision);
        assert_eq!(ui.history_cpu, [30.0, 40.0]);
        ui.history_metric = HistoryMetric::Disk;
        ui.draw_history_panel(rect, 426.0, 748.0);
        assert_eq!(ui.history_cpu, [2.0, 2.0]);
        ui.history_metric = HistoryMetric::Network;
        ui.draw_history_panel(rect, 426.0, 748.0);
        assert_eq!(ui.history_cpu, [1.0, 1.0]);

        for metric in [
            HistoryMetric::Cpu,
            HistoryMetric::Memory,
            HistoryMetric::Disk,
            HistoryMetric::Network,
        ] {
            let r = ui
                .hit_regions
                .iter()
                .find(|h| h.action == UiAction::SetHistoryMetric(metric))
                .map(|h| h.rect)
                .expect("history metric segment hit region missing");
            assert_eq!(
                ui.hit_test(r.x + r.w * 0.5, r.y + r.h * 0.5),
                UiAction::SetHistoryMetric(metric)
            );
        }
        assert!(
            ui.history_stats_top_y >= ui.history_chart_bottom_y + 12.0,
            "history stats top ({}) must be >= 12px below chart bottom ({})",
            ui.history_stats_top_y,
            ui.history_chart_bottom_y
        );
        assert!(
            ui.history_top_row_y >= ui.history_stats_bottom_y + 12.0,
            "history top processes row ({}) must be >= 12px below stats bottom ({})",
            ui.history_top_row_y,
            ui.history_stats_bottom_y
        );
        Ok(())
    }

    #[test]
    fn switching_tabs_releases_inactive_lists_and_cache_keys() -> windows_core::Result<()> {
        let mut ui = VeltUi::new(96)?;
        for tab in [
            ActiveTab::Processes,
            ActiveTab::Services,
            ActiveTab::Users,
            ActiveTab::Startup,
            ActiveTab::Hunter,
            ActiveTab::Performance,
        ] {
            ui.set_active_tab(tab);
            ui.cached_proc_items = Vec::with_capacity(256);
            ui.proc_cache_key = Some((
                1,
                ViewMode::Normal,
                ProcessFilter::All,
                SortColumn::Memory,
                false,
                false,
                String::new(),
            ));
            ui.services = Vec::with_capacity(256);
            ui.cached_svc_indices = vec![0; 256];
            ui.svc_cache_key = Some((256, String::new()));
            ui.sessions = Vec::with_capacity(256);
            ui.cached_users = Vec::with_capacity(256);
            ui.user_cache_key = Some((1, 256, String::new()));
            ui.startups = Vec::with_capacity(256);
            ui.cached_ports = vec![0; 256];
            ui.port_cache_key = Some((1, String::new()));
            ui.hunter_lockers = Vec::with_capacity(256);
            ui.history_points = Arc::from([]);
            ui.selected_threads = Vec::with_capacity(256);
            ui.selected_handles = Vec::with_capacity(256);
            ui.selected_modules = Vec::with_capacity(256);
            ui.set_active_tab(ActiveTab::Settings);
            assert_eq!(ui.cached_proc_items.capacity(), 0);
            assert_eq!(ui.services.capacity(), 0);
            assert_eq!(ui.cached_svc_indices.capacity(), 0);
            assert_eq!(ui.sessions.capacity(), 0);
            assert_eq!(ui.cached_users.capacity(), 0);
            assert_eq!(ui.startups.capacity(), 0);
            assert_eq!(ui.cached_ports.capacity(), 0);
            assert_eq!(ui.hunter_lockers.capacity(), 0);
            assert!(ui.history_points.is_empty());
            assert_eq!(ui.selected_threads.capacity(), 0);
            assert_eq!(ui.selected_handles.capacity(), 0);
            assert_eq!(ui.selected_modules.capacity(), 0);
            assert!(
                ui.proc_cache_key.is_none()
                    && ui.svc_cache_key.is_none()
                    && ui.user_cache_key.is_none()
                    && ui.port_cache_key.is_none()
            );
        }
        ui.set_active_tab(ActiveTab::Services);
        ui.services.reserve(32);
        let capacity = ui.services.capacity();
        ui.set_active_tab(ActiveTab::Services);
        assert_eq!(ui.services.capacity(), capacity);
        Ok(())
    }

    #[test]
    fn port_demand_tracks_visible_consumers() -> windows_core::Result<()> {
        let mut ui = VeltUi::new(96)?;
        let mut state = AppState::new();
        assert!(!ui.needs_ports(&state));
        state.mode = ViewMode::Pro;
        assert!(ui.needs_ports(&state));
        state.mode = ViewMode::Normal;
        state.search_query = ":8080".to_owned();
        assert!(ui.needs_ports(&state));
        ui.set_active_tab(ActiveTab::Services);
        assert!(!ui.needs_ports(&state));
        ui.set_active_tab(ActiveTab::Hunter);
        assert!(!ui.needs_ports(&state));
        ui.hunter_mode = HunterMode::Port;
        assert!(ui.needs_ports(&state));
        ui.cached_ports = vec![0; 256];
        ui.port_cache_key = Some((1, String::new()));
        ui.hunter_mode = HunterMode::File;
        ui.release_inactive_tab_data();
        assert_eq!(ui.cached_ports.capacity(), 0);
        assert!(ui.port_cache_key.is_none());
        Ok(())
    }

    #[test]
    fn tab_rendering_rebuilds_only_active_data_after_switches_and_refreshes()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt tab cache test"),
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut collector = velt_core::SystemCollector::new()?;
            let mut state = AppState::new();
            state.apply_snapshot(Arc::new(collector.collect()?));
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            for _ in 0..2 {
                for tab in [
                    ActiveTab::Processes,
                    ActiveTab::Services,
                    ActiveTab::Users,
                    ActiveTab::Hunter,
                    ActiveTab::Performance,
                    ActiveTab::Startup,
                    ActiveTab::Settings,
                ] {
                    ui.set_active_tab(tab);
                    if tab == ActiveTab::Services {
                        ui.set_services(velt_core::list_services()?);
                    }
                    if tab == ActiveTab::Users {
                        ui.set_sessions(velt_core::list_user_sessions()?);
                    }
                    ui.hunter_mode = HunterMode::Port;
                    ui.paint(hwnd, &state);
                    assert!(!ui.hit_regions.is_empty());
                    assert_eq!(ui.proc_cache_key.is_some(), tab == ActiveTab::Processes);
                    assert_eq!(ui.port_cache_key.is_some(), tab == ActiveTab::Hunter);
                    if tab != ActiveTab::Processes {
                        assert_eq!(ui.cached_proc_items.capacity(), 0);
                    }
                    if tab == ActiveTab::Hunter {
                        assert_eq!(ui.cached_ports, ui.hunter_filtered_port_indices(&state));
                    }
                }
            }
            ui.set_active_tab(ActiveTab::Users);
            let session = |username: &str| UserSession {
                session_id: 1,
                username: username.to_owned(),
                domain: String::new(),
                session_name: "Console".to_owned(),
                state: SessionState::Active,
            };
            ui.set_sessions(vec![session("Alice")]);
            ui.paint(hwnd, &state);
            assert_eq!(ui.cached_users[0].username, "Alice");
            ui.set_sessions(vec![session("Bob")]);
            ui.paint(hwnd, &state);
            assert_eq!(ui.cached_users[0].username, "Bob");
            state.search_query = "Alice".to_owned();
            ui.paint(hwnd, &state);
            assert!(ui.cached_users.is_empty());
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            DestroyWindow(hwnd)?;
        }
        result
    }

    #[test]
    fn row_formatting_reuses_storage_and_preserves_units() {
        let mut buf = String::with_capacity(256);
        let ptr = buf.as_ptr();
        for (bytes, expected) in [
            (0, "0.0 MB"),
            (1_572_864, "1.5 MB"),
            (50 * 1024 * 1024, "50 MB"),
            (1024 * 1024 * 1024, "1.00 GB"),
            (u64::MAX, "17179869184.00 GB"),
        ] {
            assert_eq!(format_mem_into(&mut buf, bytes), expected);
            assert_eq!(buf.as_ptr(), ptr);
        }
        assert_eq!(
            format_text(&mut buf, format_args!("{:.1}%", 12.25)),
            "12.2%"
        );
        assert_eq!(format_text(&mut buf, format_args!(":{}", 65535)), ":65535");
        assert_eq!(
            format_text(&mut buf, format_args!("{}  ({})", "浏览器 😀", 12)),
            "浏览器 😀  (12)"
        );
        assert_eq!(buf.as_ptr(), ptr);
    }

    #[test]
    fn context_titles_survive_repaint_and_release() -> windows_core::Result<()> {
        let mut ui = VeltUi::new(96)?;
        for _ in 0..2 {
            ui.rclick_regions.clear();
            ui.context_titles.clear();
            ui.context_titles.push_str("前一行");
            let start = ui.context_titles.len();
            ui.context_titles.push_str("浏览器 😀 · PID 123");
            ui.rclick_regions.push(RClickRegion {
                rect: Rect::new(0.0, 0.0, 100.0, 30.0),
                title: start..ui.context_titles.len(),
                target: ContextTarget::Process {
                    pid: 123,
                    has_children: false,
                    is_expanded: false,
                    is_suspended: false,
                    has_exe: true,
                    has_window: false,
                },
            });
            assert!(ui.open_context_menu_at(10.0, 10.0));
            assert_eq!(ui.context_menu.title, "浏览器 😀 · PID 123");
        }
        ui.discard_resources();
        assert!(!ui.open_context_menu_at(10.0, 10.0));
        assert!(ui.proc_cache_key.is_none());
        Ok(())
    }

    #[test]
    fn narrow_and_zero_window_sizes_never_panic() -> windows_core::Result<()> {
        assert_eq!(safe_clamp(50.0, 100.0, 80.0), 100.0);
        let mut ui = VeltUi::new(96)?;
        let state = AppState::new();
        for (w, h) in [(0u32, 0u32), (200, 120), (720, 480)] {
            ui.resize(w, h, 96);
            let _ = ui.compute_shell_layout();
            let _ = ui.update_hover(10.0, 10.0);
            let _ = ui.scroll_by_page(1.0, 10);
            let _ = ui.scroll_to_edge(true, 10);
            let _ = ui.palette_suggestions(&state);
        }
        Ok(())
    }

    #[test]
    fn wheel_and_drawer_scroll_interpolate_smoothly_and_snap_within_half_px()
    -> windows_core::Result<()> {
        let mut ui = VeltUi::new(192)?;
        let state = AppState::new();
        ui.list_viewport = Rect::new(200.0, 100.0, 600.0, 400.0);
        ui.list_content_h = 2000.0;
        assert!(ui.scroll_at(300.0, 200.0, -0.25, 0));
        assert!((ui.scroll_target - 21.0).abs() < 0.01);
        assert_eq!(ui.scroll_offset, 0.0);
        for _ in 0..600 {
            if !ui.tick_animations(&state).1 {
                break;
            }
        }
        assert_eq!(ui.scroll_offset, ui.scroll_target);

        ui.drawer_panel_rect = Rect::new(840.0, 50.0, 360.0, 600.0);
        ui.drawer_viewport = Rect::new(850.0, 120.0, 340.0, 400.0);
        ui.drawer_content_h = 1200.0;
        assert!(ui.scroll_at(900.0, 200.0, -0.5, 0));
        assert!((ui.drawer_scroll_target - 36.0).abs() < 0.01);
        assert_eq!(ui.drawer_scroll_offset, 0.0);
        for _ in 0..600 {
            if !ui.tick_animations(&state).1 {
                break;
            }
        }
        assert_eq!(ui.drawer_scroll_offset, ui.drawer_scroll_target);
        Ok(())
    }

    #[test]
    fn overlay_isolation_and_scroll_clamping_work() -> windows_core::Result<()> {
        let mut ui = VeltUi::new(96)?;
        ui.list_viewport = Rect::new(200.0, 100.0, 600.0, 400.0);
        ui.list_content_h = 1200.0;
        ui.scroll_offset = 500.0;
        ui.scroll_target = 500.0;
        ui.clamp_list_scroll(400.0, 200.0);
        assert_eq!(ui.scroll_offset, 0.0);
        assert_eq!(ui.scroll_target, 0.0);

        ui.list_content_h = 1200.0;
        ui.palette_open = true;
        assert!(!ui.scroll_at(300.0, 200.0, -1.0, 50));
        assert!(ui.double_click_at(300.0, 200.0).is_none());
        assert!(!ui.open_context_menu_at(300.0, 200.0));
        assert!(!ui.start_scrollbar_drag(300.0, 200.0));
        ui.palette_open = false;

        ui.search_focused = true;
        ui.rule_input_focused = true;
        ui.set_active_tab(ActiveTab::Settings);
        assert!(!ui.search_focused);
        assert!(!ui.rule_input_focused);
        Ok(())
    }

    #[test]
    fn nav_indicator_snaps_to_initial_tab_and_header_omits_ctrl_k_button()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt nav indicator test"),
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let state = AppState::new();

            // 1. Default startup on Processes tab
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            assert!(ui.nav_indicator_y.is_none());
            assert_eq!(ui.tick_animations(&state), (false, false));
            assert!(ui.nav_indicator_y.is_none());

            ui.paint(hwnd, &state);
            let proc_btn = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::SelectTab(ActiveTab::Processes))
                .expect("Processes sidebar button");
            assert_eq!(ui.nav_indicator_y, Some(proc_btn.rect.y + 7.5));
            assert_eq!(ui.nav_indicator_y, Some(ui.target_nav_indicator_y()));

            // Header embeds ⌘K palette trigger inside search bar while spy & search remain spaced cleanly
            assert!(
                ui.hit_regions
                    .iter()
                    .any(|r| r.action == UiAction::OpenPalette)
            );
            let spy_btn = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::StartWindowSpy)
                .expect("Window spy button");
            assert!(ui.search_rect.x + ui.search_rect.w <= spy_btn.rect.x - 12.0 + 0.01);

            // Subsequent tab switch animates from the snapped position
            ui.set_active_tab(ActiveTab::Services);
            let before_y = ui.nav_indicator_y.expect("initialized indicator");
            assert!(ui.tick_animations(&state).0);
            let after_y = ui.nav_indicator_y.expect("animating indicator");
            assert!(after_y > before_y);

            // 2. Custom default_tab startup (e.g. Performance, Hunter, Settings)
            for tab in [
                ActiveTab::Performance,
                ActiveTab::Startup,
                ActiveTab::Hunter,
                ActiveTab::MemoryCleaner,
                ActiveTab::Settings,
            ] {
                let mut custom_ui = VeltUi::new(96)?;
                custom_ui.set_render_preference(RenderPreference::Software);
                custom_ui.active_tab = tab;
                assert!(custom_ui.nav_indicator_y.is_none());
                custom_ui.paint(hwnd, &state);
                let btn = custom_ui
                    .hit_regions
                    .iter()
                    .find(|r| r.action == UiAction::SelectTab(tab))
                    .expect("target sidebar button");
                assert_eq!(custom_ui.nav_indicator_y, Some(btn.rect.y + 7.5));
            }
            Ok(())
        })();
        // SAFETY: hwnd was created above and is destroyed once at test end.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn row_density_and_nav_index_round_trip() {
        let mut ui = VeltUi::new(96).expect("VeltUi init");
        ui.row_density = 0;
        assert_eq!(ui.row_height(), 28.0);
        ui.row_density = 1;
        assert_eq!(ui.row_height(), 34.0);
        ui.row_density = 2;
        assert_eq!(ui.row_height(), 40.0);

        for idx in 0..=7 {
            let tab = ActiveTab::from_nav_index(idx);
            assert_eq!(tab.nav_index(), idx as usize);
        }
        assert_eq!(ActiveTab::from_nav_index(8), ActiveTab::Processes);
        assert_eq!(ActiveTab::from_nav_index(99), ActiveTab::Processes);
    }

    #[test]
    fn close_modal_state_and_hit_blocking() {
        let mut ui = VeltUi::new(96).expect("VeltUi init");
        assert!(!ui.close_modal_open);
        assert!(!ui.close_modal_remember);
        assert!(!ui.any_overlay_open());

        ui.open_close_modal();
        assert!(ui.close_modal_open);
        assert!(!ui.close_modal_remember);
        assert!(ui.any_overlay_open());

        ui.toggle_close_modal_remember();
        assert!(ui.close_modal_remember);
        ui.toggle_close_modal_remember();
        assert!(!ui.close_modal_remember);

        ui.toggle_close_modal_remember();
        assert!(ui.close_modal_remember);
        ui.dismiss_close_modal();
        assert!(!ui.close_modal_open);
        assert!(!ui.close_modal_remember);
        assert!(!ui.any_overlay_open());
    }

    #[test]
    fn memory_cleaner_scroll_matches_rendered_bounds_without_bounce()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt memory cleaner scroll test"),
                WS_POPUP,
                0,
                0,
                1100,
                620,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let state = AppState::new();
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.set_active_tab(ActiveTab::MemoryCleaner);
            ui.resize(1100, 620, 96);

            // 1. Initial render with 0 logs: content exceeds 620px window body, scroll starts at 0.
            ui.paint(hwnd, &state);
            let body = ui.list_viewport;
            assert!(body.h > 0.0);
            let max_scroll_0 = (ui.list_content_h - body.h).max(0.0);
            assert!(max_scroll_0 > 0.0);
            assert_eq!(ui.scroll_offset, 0.0);
            assert_eq!(ui.scroll_target, 0.0);

            // 2. Scroll to bottom via wheel (total_rows = 0) and verify zero bounce across re-renders.
            let cx = body.x + body.w * 0.5;
            let cy = body.y + body.h * 0.5;
            for _ in 0..20 {
                ui.scroll_at(cx, cy, -1.0, 0);
            }
            for _ in 0..600 {
                if !ui.tick_animations(&state).1 {
                    break;
                }
            }
            assert!((ui.scroll_offset - max_scroll_0).abs() < 0.01);
            assert_eq!(ui.scroll_offset, ui.scroll_target);
            assert!(!ui.scroll_at(cx, cy, -1.0, 0));
            ui.paint(hwnd, &state);
            assert!((ui.scroll_offset - max_scroll_0).abs() < 0.01);
            assert_eq!(ui.scroll_offset, ui.scroll_target);
            let _ = ui.tick_animations(&state);
            assert!((ui.scroll_offset - max_scroll_0).abs() < 0.01);
            assert_eq!(ui.scroll_offset, ui.scroll_target);

            // 3. Scroll back to top and verify zero bounce.
            for _ in 0..20 {
                ui.scroll_at(cx, cy, 1.0, 0);
            }
            for _ in 0..600 {
                if !ui.tick_animations(&state).1 {
                    break;
                }
            }
            assert_eq!(ui.scroll_offset, 0.0);
            assert_eq!(ui.scroll_target, 0.0);
            assert!(!ui.scroll_at(cx, cy, 1.0, 0));
            ui.paint(hwnd, &state);
            assert_eq!(ui.scroll_offset, 0.0);
            assert_eq!(ui.scroll_target, 0.0);

            // 4. Add log entries -> scroll to new bottom -> reduce logs -> verify clean clamp & zero bounce.
            ui.mem_clean_logs = (0..8)
                .map(|i| MemoryCleanLogEntry {
                    timestamp_unix: 1_700_000_000 + i * 60,
                    trigger: "手动",
                    before_pct: 70,
                    after_pct: 52,
                    freed_bytes: 512 * 1024 * 1024,
                })
                .collect();
            ui.paint(hwnd, &state);
            let max_scroll_8 = (ui.list_content_h - ui.list_viewport.h).max(0.0);
            assert!(max_scroll_8 > max_scroll_0);
            assert!(ui.scroll_to_edge(true, 0));
            assert!((ui.scroll_offset - max_scroll_8).abs() < 0.01);
            ui.paint(hwnd, &state);
            assert!((ui.scroll_offset - max_scroll_8).abs() < 0.01);
            assert_eq!(ui.scroll_offset, ui.scroll_target);

            ui.mem_clean_logs.truncate(1);
            ui.paint(hwnd, &state);
            assert!((ui.scroll_offset - max_scroll_0).abs() < 0.01);
            assert_eq!(ui.scroll_offset, ui.scroll_target);
            ui.paint(hwnd, &state);
            assert!((ui.scroll_offset - max_scroll_0).abs() < 0.01);
            let _ = ui.tick_animations(&state);
            assert_eq!(ui.scroll_offset, ui.scroll_target);

            Ok(())
        })();
        // SAFETY: `hwnd` was created in this test and is destroyed before returning.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    fn rects_overlap(a: Rect, b: Rect) -> bool {
        let eps = 0.01;
        a.x < b.x + b.w - eps
            && a.x + a.w > b.x + eps
            && a.y < b.y + b.h - eps
            && a.y + a.h > b.y + eps
    }

    #[test]
    fn header_controls_never_overlap_across_window_sizes() -> Result<(), Box<dyn std::error::Error>>
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos, WS_POPUP,
        };
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt header overlap test"),
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let state = AppState::new();
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);

            for (w, h) in [(480, 480), (600, 480), (720, 480), (826, 520), (1240, 780)] {
                // SAFETY: hwnd is valid and owned by this test.
                unsafe {
                    SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER)?;
                }
                ui.resize(w as u32, h as u32, 96);
                for tab in [ActiveTab::Settings, ActiveTab::Processes] {
                    ui.set_active_tab(tab);
                    ui.paint(hwnd, &state);
                    if w >= 1000 {
                        assert!(ui.search_rect.w > 0.0);
                    }
                    for i in 0..ui.header_control_rects.len() {
                        for j in (i + 1)..ui.header_control_rects.len() {
                            let a = ui.header_control_rects[i];
                            let b = ui.header_control_rects[j];
                            assert!(
                                !rects_overlap(a, b),
                                "Header overlap at {w}x{h} on {tab:?}: {a:?} vs {b:?}"
                            );
                        }
                    }
                }
            }
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn settings_hit_regions_never_overlap_across_window_sizes()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos, WS_POPUP,
        };
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt settings overlap test"),
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let state = AppState::new();
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.set_active_tab(ActiveTab::Settings);

            for (w, h) in [(720, 480), (826, 520), (992, 624), (1240, 780)] {
                // SAFETY: hwnd is valid and owned by this test.
                unsafe {
                    SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER)?;
                }
                ui.resize(w as u32, h as u32, 96);
                ui.scroll_offset = 0.0;
                ui.scroll_target = 0.0;
                ui.paint(hwnd, &state);
                for i in 0..ui.hit_regions.len() {
                    for j in (i + 1)..ui.hit_regions.len() {
                        let a = ui.hit_regions[i].rect;
                        let b = ui.hit_regions[j].rect;
                        assert!(
                            !rects_overlap(a, b),
                            "Settings HitRegion overlap at {w}x{h} (top): {:?} ({a:?}) vs {:?} ({b:?})",
                            ui.hit_regions[i].action,
                            ui.hit_regions[j].action
                        );
                    }
                }
                ui.scroll_to_edge(true, 0);
                ui.paint(hwnd, &state);
                for i in 0..ui.hit_regions.len() {
                    for j in (i + 1)..ui.hit_regions.len() {
                        let a = ui.hit_regions[i].rect;
                        let b = ui.hit_regions[j].rect;
                        assert!(
                            !rects_overlap(a, b),
                            "Settings HitRegion overlap at {w}x{h} (bottom): {:?} ({a:?}) vs {:?} ({b:?})",
                            ui.hit_regions[i].action,
                            ui.hit_regions[j].action
                        );
                    }
                }
            }
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn settings_category_pages_switch_cleanly_and_reset_scroll()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt settings category test"),
                WS_POPUP,
                0,
                0,
                960,
                560,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let state = AppState::new();
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.set_active_tab(ActiveTab::Settings);
            ui.resize(960, 560, 96);
            ui.paint(hwnd, &state);

            // Appearance page exceeds 560px height and can scroll smoothly.
            assert!(ui.scroll(-2.0, 0));
            assert!(ui.scroll_target > 0.0);
            let _ = ui.tick_animations(&state);
            assert!(ui.scroll_offset > 0.0);

            for (idx, expected_action) in [
                (4usize, UiAction::CheckForUpdates),
                (5, UiAction::AddRule),
                (1, UiAction::ToggleFloatingPill),
                (2, UiAction::ToggleIfeo),
                (3, UiAction::SetRenderPref(RenderPreference::Auto)),
                (0, UiAction::SetThemeDark(true)),
            ] {
                let hr = ui
                    .hit_regions
                    .iter()
                    .find(|h| h.action == UiAction::JumpSettingsSection(idx))
                    .map(|h| h.rect)
                    .ok_or_else(|| format!("missing settings category button {idx}"))?;
                let cx = hr.x + hr.w * 0.5;
                let cy = hr.y + hr.h * 0.5;
                assert_eq!(ui.hit_test(cx, cy), UiAction::JumpSettingsSection(idx));

                ui.set_settings_category(idx);
                assert_eq!(ui.settings_category, idx);
                assert_eq!(ui.scroll_offset, 0.0);
                assert_eq!(ui.scroll_target, 0.0);

                ui.paint(hwnd, &state);
                assert!(
                    ui.hit_regions.iter().any(|h| h.action == expected_action),
                    "category {idx} should render {expected_action:?}"
                );
            }
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn startup_tab_scrolls_smoothly_when_items_exceed_viewport_without_bounce()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt startup scroll test"),
                WS_POPUP,
                0,
                0,
                960,
                560,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let state = AppState::new();
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.set_active_tab(ActiveTab::Startup);
            ui.resize(960, 560, 96);

            let items: Vec<StartupItem> = (0..32)
                .map(|i| StartupItem {
                    id: format!("hkcu:{i}"),
                    name: format!("App {i}"),
                    command: format!(r#""C:\Program Files\App{i}\app.exe""#),
                    source: StartupSource::RegistryCurrentUser,
                    enabled: i % 2 == 0,
                })
                .collect();
            ui.set_startups(items);
            ui.paint(hwnd, &state);

            assert!(ui.list_content_h > ui.list_viewport.h);
            assert!(ui.scrollbar_thumb.h > 0.0);

            let vp = ui.list_viewport;
            let cx = vp.x + vp.w * 0.5;
            let cy = vp.y + vp.h * 0.5;
            assert!(ui.scroll_at(cx, cy, -2.0, 0));
            for _ in 0..600 {
                if !ui.tick_animations(&state).1 {
                    break;
                }
            }
            let after_down = ui.scroll_offset;
            assert!(after_down > 0.0);

            // Repaint must not bounce scroll_offset back to 0.
            ui.paint(hwnd, &state);
            assert!((ui.scroll_offset - after_down).abs() < 0.01);

            // Scroll to bottom and verify clamping at max_scroll without bounce.
            let max_scroll = (ui.list_content_h - ui.list_viewport.h).max(0.0);
            assert!(ui.scroll_at(cx, cy, -100.0, 0));
            for _ in 0..600 {
                if !ui.tick_animations(&state).1 {
                    break;
                }
            }
            assert!((ui.scroll_offset - max_scroll).abs() < 0.01);
            ui.paint(hwnd, &state);
            assert!((ui.scroll_offset - max_scroll).abs() < 0.01);

            // Scroll back up to top.
            assert!(ui.scroll_at(cx, cy, 100.0, 0));
            for _ in 0..600 {
                if !ui.tick_animations(&state).1 {
                    break;
                }
            }
            assert_eq!(ui.scroll_offset, 0.0);
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn startup_tab_add_button_hit_test_and_hkcu_context_menu_delete()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; the test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("Velt startup add/delete test"),
                WS_POPUP,
                0,
                0,
                960,
                560,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let state = AppState::new();
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.set_active_tab(ActiveTab::Startup);
            ui.resize(960, 560, 96);
            ui.set_startups(vec![
                StartupItem {
                    id: "hkcu".to_owned(),
                    name: "UserApp".to_owned(),
                    command: r"C:\Tools\user.exe".to_owned(),
                    source: StartupSource::RegistryCurrentUser,
                    enabled: true,
                },
                StartupItem {
                    id: "hklm".to_owned(),
                    name: "SystemApp".to_owned(),
                    command: r"C:\Windows\sys.exe".to_owned(),
                    source: StartupSource::RegistryLocalMachine,
                    enabled: true,
                },
            ]);
            ui.paint(hwnd, &state);

            let add_rect = ui
                .hit_regions
                .iter()
                .find(|h| h.action == UiAction::AddStartupItem)
                .map(|h| h.rect)
                .ok_or("missing + 添加启动项 button hit region")?;
            assert_eq!(
                ui.hit_test(add_rect.x + add_rect.w * 0.5, add_rect.y + add_rect.h * 0.5),
                UiAction::AddStartupItem
            );

            assert_eq!(ui.rclick_regions.len(), 2);
            let r0 = ui.rclick_regions[0].rect;
            assert!(ui.open_context_menu_at(r0.x + 12.0, r0.y + 12.0));
            assert!(ui.context_menu.items.iter().any(
                |item| matches!(&item.action, UiAction::DeleteStartupItem(id) if id.as_ref() == "hkcu")
            ));
            // Refreshing startups without the anchored id safely cancels the open context menu.
            ui.set_startups(vec![StartupItem {
                id: "hklm".to_owned(),
                name: "SystemApp".to_owned(),
                command: r"C:\Tools\sys.exe".to_owned(),
                source: StartupSource::RegistryLocalMachine,
                enabled: true,
            }]);
            assert!(!ui.is_context_menu_open());
            ui.close_context_menu();

            let r1 = ui.rclick_regions[1].rect;
            assert!(ui.open_context_menu_at(r1.x + 12.0, r1.y + 12.0));
            assert!(
                !ui.context_menu
                    .items
                    .iter()
                    .any(|item| matches!(item.action, UiAction::DeleteStartupItem(_)))
            );
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn drawer_close_button_and_tree_expand_work_while_inspector_open()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use velt_core::{ProcessGroup, ProcessSample, SystemSnapshot, SystemSummary};
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        fn make_proc(pid: u32, ppid: u32, mem_mb: u64) -> ProcessSample {
            let empty_arc: Arc<str> = Arc::from("");
            ProcessSample {
                pid,
                ppid,
                name: "worker.exe".to_owned(),
                group: ProcessGroup::App,
                cpu_percent: 1.0,
                private_working_set: mem_mb * 1024 * 1024,
                disk_bytes_per_sec: 0,
                net_bps: 0,
                threads: 4,
                handles: 32,
                priority_base: 8,
                is_suspended: false,
                session_id: 1,
                commit_bytes: mem_mb * 1024 * 1024,
                kernel_percent: 0.2,
                user_percent: 0.8,
                read_total_bytes: 0,
                write_total_bytes: 0,
                create_time: 100,
                exe_path: Arc::clone(&empty_arc),
                file_description: Arc::clone(&empty_arc),
                window_title: String::new(),
                subprocess_role: String::new(),
                semantic_tag: String::new(),
                user: empty_arc,
                arch: "x64".to_owned(),
                integrity: "中".to_owned(),
                is_efficiency_mode: false,
                is_hung: false,
                has_visible_window: false,
                category: velt_core::ProcessCategory::Background,
                gpu_percent: 0.0,
            }
        }

        // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiDrawerTreeTest"),
                WS_POPUP,
                0,
                0,
                1200,
                760,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            state.mode = ViewMode::Pro;
            state.selected_pid = Some(100);
            state.apply_snapshot(Arc::new(SystemSnapshot {
                timestamp_ms: 1_000,
                summary: SystemSummary::default(),
                processes: vec![
                    make_proc(100, 4, 200),
                    make_proc(101, 100, 50),
                    make_proc(102, 100, 40),
                ],
                ports: Vec::new(),
            }));

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(1200, 760, 96);
            ui.drawer_open = true;
            ui.drawer_progress = 1.0;

            ui.paint(hwnd, &state);
            let close_region = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::CloseDrawer)
                .map(|r| r.rect)
                .expect("CloseDrawer hit region missing");
            assert!(close_region.x >= ui.drawer_panel_rect.x + ui.drawer_panel_rect.w - 48.0);
            assert_eq!(
                ui.hit_test(
                    close_region.x + close_region.w * 0.5,
                    close_region.y + close_region.h * 0.5
                ),
                UiAction::CloseDrawer
            );

            // Toggle tree view via unified View popover while inspector drawer is open.
            ui.col_menu_open = true;
            ui.paint(hwnd, &state);
            let tree_btn = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::ToggleTreeView)
                .map(|r| r.rect)
                .expect("ToggleTreeView hit region missing");
            assert_eq!(
                ui.hit_test(tree_btn.x + tree_btn.w * 0.5, tree_btn.y + tree_btn.h * 0.5),
                UiAction::ToggleTreeView
            );
            ui.col_menu_open = false;
            state.tree_view = true;
            ui.paint(hwnd, &state);
            assert_eq!(state.visible_process_items().len(), 3);

            // Click chevron and double-click parent row while inspector drawer is open.
            let chev = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::ToggleExpandPid(100))
                .map(|r| r.rect)
                .expect("ToggleExpandPid(100) chevron missing in tree view");
            assert_eq!(
                ui.hit_test(chev.x + chev.w * 0.5, chev.y + chev.h * 0.5),
                UiAction::ToggleExpandPid(100)
            );
            assert!(
                ui.dbl_regions
                    .iter()
                    .any(|r| r.action == DoubleClickAction::ToggleTreeNode(100))
            );
            state.toggle_tree_node(100);
            assert_eq!(state.visible_process_items().len(), 1);
            state.toggle_tree_node(100);
            assert_eq!(state.visible_process_items().len(), 3);

            // Normal-mode group expansion also works while inspector drawer is open.
            state.mode = ViewMode::Normal;
            state.tree_view = false;
            ui.paint(hwnd, &state);
            assert_eq!(state.visible_process_items().len(), 2);
            let group_chev = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::ToggleExpandPid(100))
                .map(|r| r.rect)
                .expect("ToggleExpandPid(100) chevron missing in group view");
            assert_eq!(
                ui.hit_test(
                    group_chev.x + group_chev.w * 0.5,
                    group_chev.y + group_chev.h * 0.5
                ),
                UiAction::ToggleExpandPid(100)
            );
            assert!(
                ui.dbl_regions
                    .iter()
                    .any(|r| r.action == DoubleClickAction::ToggleExpandGroup(100))
            );
            state.toggle_group_expanded("worker.exe");
            assert_eq!(state.visible_process_items().len(), 5);

            // Closing the drawer drives drawer_progress toward 0.
            ui.drawer_open = false;
            let (active, _) = ui.tick_animations(&state);
            assert!(active);
            assert!(ui.drawer_progress < 1.0);
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn column_divider_drag_moves_with_mouse_and_complements_neighbors()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiColDividerTest"),
                WS_POPUP,
                0,
                0,
                1280,
                760,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            state.mode = ViewMode::Pro;

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(1280, 760, 96);
            ui.paint(hwnd, &state);

            // Divider 0: Name (flex) | PID (col 0, default 60, min 56)
            let d0 = ui.col_dividers[0];
            let d1 = ui.col_dividers[1];
            let orig_d0_x = d0.x;
            let orig_d1_x = d1.x;
            let div_y = (d0.y0 + d0.y1) * 0.5;

            // Drag Name | PID left by -30px -> divider moves left -30px, PID widens +30px (60 -> 90).
            assert!(ui.start_resize_drag(orig_d0_x, div_y));
            assert!(ui.update_resize_drag(orig_d0_x - 30.0));
            ui.stop_resize_drag();
            ui.paint(hwnd, &state);
            assert!((ui.col_dividers[0].x - (orig_d0_x - 30.0)).abs() < 0.5);
            assert_eq!(ui.col_w(0, 0, 60.0), 90.0);
            // Right neighbor divider (PID | Status) stays put!
            assert!((ui.col_dividers[1].x - orig_d1_x).abs() < 0.5);

            // Drag Name | PID right by +30px from new position -> divider moves right +30px back to orig_d0_x.
            let cur_d0_x = ui.col_dividers[0].x;
            assert!(ui.start_resize_drag(cur_d0_x, div_y));
            assert!(ui.update_resize_drag(cur_d0_x + 30.0));
            ui.stop_resize_drag();
            ui.paint(hwnd, &state);
            assert!((ui.col_dividers[0].x - orig_d0_x).abs() < 0.5);
            assert_eq!(ui.col_w(0, 0, 60.0), 60.0);

            // Now widen PID via Name | PID (-30 -> PID=90), then drag PID | Status right (+20) and left (-15).
            assert!(ui.start_resize_drag(orig_d0_x, div_y));
            assert!(ui.update_resize_drag(orig_d0_x - 30.0));
            ui.stop_resize_drag();
            ui.paint(hwnd, &state);
            let d0_before = ui.col_dividers[0].x;
            let d1_before = ui.col_dividers[1].x;
            let d2_before = ui.col_dividers[2].x;
            let sum_before = ui.col_w(0, 0, 60.0) + ui.col_w(0, 1, 78.0);

            assert!(ui.start_resize_drag(d1_before, div_y));
            assert!(ui.update_resize_drag(d1_before + 20.0));
            ui.stop_resize_drag();
            ui.paint(hwnd, &state);
            assert!((ui.col_dividers[1].x - (d1_before + 20.0)).abs() < 0.5);
            assert!((ui.col_dividers[0].x - d0_before).abs() < 0.5);
            assert!((ui.col_dividers[2].x - d2_before).abs() < 0.5);
            assert_eq!(ui.col_w(0, 0, 60.0), 110.0);
            assert_eq!(ui.col_w(0, 1, 78.0), 58.0);
            assert_eq!(ui.col_w(0, 0, 60.0) + ui.col_w(0, 1, 78.0), sum_before);

            let d1_mid = ui.col_dividers[1].x;
            assert!(ui.start_resize_drag(d1_mid, div_y));
            assert!(ui.update_resize_drag(d1_mid - 15.0));
            ui.stop_resize_drag();
            ui.paint(hwnd, &state);
            assert!((ui.col_dividers[1].x - (d1_mid - 15.0)).abs() < 0.5);
            assert_eq!(ui.col_w(0, 0, 60.0), 95.0);
            assert_eq!(ui.col_w(0, 1, 78.0), 73.0);
            assert_eq!(ui.col_w(0, 0, 60.0) + ui.col_w(0, 1, 78.0), sum_before);

            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn search_and_palette_clear_buttons_hit_test_and_selection_render()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiSearchClearTest"),
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            state.search_query = "chrome.exe".to_owned();

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.search_focused = true;
            ui.text_selected_all = true;
            ui.paint(hwnd, &state);

            let clear_region = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::ClearSearch)
                .map(|r| r.rect)
                .expect("ClearSearch hit region missing when search_query is non-empty");
            assert!(clear_region.x >= ui.search_rect.x + ui.search_rect.w - 64.0);
            assert_eq!(
                ui.hit_test(
                    clear_region.x + clear_region.w * 0.5,
                    clear_region.y + clear_region.h * 0.5,
                ),
                UiAction::ClearSearch
            );
            assert_eq!(
                ui.hit_test(ui.search_rect.x + 16.0, ui.search_rect.y + 14.0),
                UiAction::FocusSearch
            );

            ui.palette_open = true;
            ui.palette_input = "kill :8080".to_owned();
            ui.paint(hwnd, &state);
            let palette_clear = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::ClearPaletteInput)
                .map(|r| r.rect)
                .expect("ClearPaletteInput hit region missing when palette_input is non-empty");
            assert_eq!(
                ui.hit_test(
                    palette_clear.x + palette_clear.w * 0.5,
                    palette_clear.y + palette_clear.h * 0.5,
                ),
                UiAction::ClearPaletteInput
            );
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn network_adapter_panel_emits_all_and_single_adapter_hit_regions()
    -> Result<(), Box<dyn std::error::Error>> {
        use velt_core::{NetworkAdapterSample, SystemSnapshot, SystemSummary};
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiNetAdapterTest"),
                WS_POPUP,
                0,
                0,
                1240,
                780,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            state.apply_snapshot(Arc::new(SystemSnapshot {
                timestamp_ms: 1_000,
                summary: SystemSummary {
                    net_adapter_name: "全部网卡 (2)".to_owned(),
                    net_rx_bytes_per_sec: 1_500_000,
                    net_tx_bytes_per_sec: 300_000,
                    net_adapters: vec![
                        NetworkAdapterSample {
                            luid: 101,
                            name: "Ethernet".to_owned(),
                            description: "Intel I225-V".to_owned(),
                            is_hardware: true,
                            is_default_egress: false,
                            rx_bytes_per_sec: 1_000_000,
                            tx_bytes_per_sec: 200_000,
                            link_speed_bps: 2_500_000_000,
                        },
                        NetworkAdapterSample {
                            luid: 202,
                            name: "VPN".to_owned(),
                            description: "WireGuard Tunnel".to_owned(),
                            is_hardware: false,
                            is_default_egress: false,
                            rx_bytes_per_sec: 500_000,
                            tx_bytes_per_sec: 100_000,
                            link_speed_bps: 1_000_000_000,
                        },
                    ],
                    ..SystemSummary::default()
                },
                processes: Vec::new(),
                ports: Vec::new(),
            }));

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.set_active_tab(ActiveTab::Performance);
            ui.active_metric = PerfMetric::Network;
            ui.paint(hwnd, &state);

            for expected in [
                UiAction::SelectNetAdapter(None),
                UiAction::SelectNetAdapter(Some(101)),
                UiAction::SelectNetAdapter(Some(202)),
            ] {
                let rect = ui
                    .hit_regions
                    .iter()
                    .find(|r| r.action == expected)
                    .map(|r| r.rect)
                    .expect("network adapter hit region missing");
                assert_eq!(
                    ui.hit_test(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
                    expected
                );
            }

            let dns_rect = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::FlushDnsCache)
                .map(|r| r.rect)
                .expect("FlushDnsCache hit region missing");
            assert_eq!(
                ui.hit_test(dns_rect.x + dns_rect.w * 0.5, dns_rect.y + dns_rect.h * 0.5),
                UiAction::FlushDnsCache
            );
            assert!(
                ui.net_adapter_panel_y >= ui.net_stats_bottom_y + 12.0,
                "adapter panel top ({}) must be >= 12px below stat cards bottom ({})",
                ui.net_adapter_panel_y,
                ui.net_stats_bottom_y
            );

            state.select_net_adapter(Some(101));
            ui.paint(hwnd, &state);
            let (title, value, scale, stats) = ui.perf_text.as_ref().unwrap();
            assert_eq!(title, "网络 · Ethernet");
            assert_eq!(value, "1.1 MB/s");
            assert!((*scale - network_chart_max(1_000_000.0 / (1024.0 * 1024.0))).abs() < 0.001);
            assert_eq!(stats[0].1, "0.95 MB/s");
            assert_eq!(stats[1].1, "0.19 MB/s");
            state.paused = true;
            state.select_net_adapter(Some(202));
            ui.paint(hwnd, &state);
            let (title, value, _, stats) = ui.perf_text.as_ref().unwrap();
            assert_eq!(title, "网络 · VPN");
            assert_eq!(value, "0.6 MB/s");
            assert_eq!(stats[0].1, "0.48 MB/s");
            assert_eq!(stats[1].1, "0.10 MB/s");
            state.select_net_adapter(Some(999));
            ui.paint(hwnd, &state);
            let (title, value, scale, _) = ui.perf_text.as_ref().unwrap();
            assert_eq!(title, "网络 · 所选网卡已断开");
            assert_eq!(value, "0.0 MB/s");
            assert_eq!(*scale, 0.5);
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn process_and_detail_column_headers_hit_test_and_toggle_sort_without_divider_conflict()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiColumnSortTest"),
                WS_POPUP,
                0,
                0,
                1280,
                760,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            state.mode = ViewMode::Pro;

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.show_col_status = true;
            ui.show_col_gpu = true;
            ui.show_col_disk = true;
            ui.show_col_net = true;
            ui.show_col_threads = true;
            ui.resize(1280, 760, 96);
            ui.paint(hwnd, &state);

            for expected_col in [
                SortColumn::Name,
                SortColumn::Pid,
                SortColumn::Status,
                SortColumn::Cpu,
                SortColumn::Gpu,
                SortColumn::Memory,
                SortColumn::Disk,
                SortColumn::Net,
                SortColumn::Threads,
                SortColumn::Port,
            ] {
                let rect = ui
                    .hit_regions
                    .iter()
                    .find(|r| r.action == UiAction::SortBy(expected_col))
                    .map(|r| r.rect)
                    .unwrap_or_else(|| {
                        panic!("missing process header hit region for {expected_col:?}")
                    });
                let action = ui.hit_test(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                assert_eq!(action, UiAction::SortBy(expected_col));
            }

            // Clicking Disk header sorts desc on first click, asc on second click.
            let disk_rect = ui
                .hit_regions
                .iter()
                .find(|r| r.action == UiAction::SortBy(SortColumn::Disk))
                .map(|r| r.rect)
                .unwrap();
            if let UiAction::SortBy(col) = ui.hit_test(
                disk_rect.x + disk_rect.w * 0.5,
                disk_rect.y + disk_rect.h * 0.5,
            ) {
                state.toggle_sort(col);
            }
            assert_eq!(state.sort, SortColumn::Disk);
            assert!(!state.sort_asc);

            ui.paint(hwnd, &state);
            if let UiAction::SortBy(col) = ui.hit_test(
                disk_rect.x + disk_rect.w * 0.5,
                disk_rect.y + disk_rect.h * 0.5,
            ) {
                state.toggle_sort(col);
            }
            assert_eq!(state.sort, SortColumn::Disk);
            assert!(state.sort_asc);

            // Divider drag zone must not trigger header sort.
            let d0 = ui.col_dividers[0];
            let div_y = (d0.y0 + d0.y1) * 0.5;
            assert!(ui.is_resize_hover(d0.x, div_y));
            assert_eq!(ui.hit_test(d0.x, div_y), UiAction::None);

            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn sidebar_icons_have_consistent_centered_non_overlapping_layout()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiSidebarIconTest"),
                WS_POPUP,
                0,
                0,
                1200,
                760,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(1200, 760, 96);
            let state = AppState::new();
            ui.paint(hwnd, &state);

            let expected_tabs = [
                ActiveTab::Processes,
                ActiveTab::Performance,
                ActiveTab::Startup,
                ActiveTab::Users,
                ActiveTab::Services,
                ActiveTab::Hunter,
                ActiveTab::MemoryCleaner,
                ActiveTab::Settings,
            ];
            assert_eq!(ui.sidebar_nav_rects.len(), expected_tabs.len());
            for (idx, &tab) in expected_tabs.iter().enumerate() {
                let (recorded_tab, btn, icon) = ui.sidebar_nav_rects[idx];
                assert_eq!(recorded_tab, tab);
                assert_eq!(icon.w, 16.0);
                assert_eq!(icon.h, 16.0);
                assert!(icon.x >= btn.x + 10.0);
                assert!(icon.y >= btn.y + 4.0);
                assert!(icon.x + icon.w < btn.x + 36.0);
                assert!(icon.y + icon.h <= btn.y + btn.h - 4.0);
                let btn_cy = btn.y + btn.h * 0.5;
                let icon_cy = icon.y + icon.h * 0.5;
                assert!((btn_cy - icon_cy).abs() <= 0.5);
            }
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn sidebar_icon_rect_scales_harmoniously_with_font_scale() {
        let btn = Rect::new(10.0, 68.0, 176.0, 33.0);
        let r95 = sidebar_icon_rect(btn, 0.95);
        let r100 = sidebar_icon_rect(btn, 1.0);
        let r110 = sidebar_icon_rect(btn, 1.1);
        assert_eq!(r95.w, 15.0);
        assert_eq!(r95.h, 15.0);
        assert_eq!(r100.w, 16.0);
        assert_eq!(r100.h, 16.0);
        assert_eq!(r110.w, 18.0);
        assert_eq!(r110.h, 18.0);
        for r in [r95, r100, r110] {
            assert!(r.y >= btn.y);
            assert!(r.y + r.h <= btn.y + btn.h);
            assert!((btn.y + btn.h * 0.5 - (r.y + r.h * 0.5)).abs() <= 0.5);
        }
    }

    #[test]
    fn name_cell_layout_stays_single_line_and_never_overflows() {
        let wide = layout_name_cell_segments(50.0, 260.0, 90.0, Some(64.0), true);
        assert_eq!(wide.primary_rect_w, 90.0);
        let (px, pw) = wide.tag_rect.expect("tag pill should fit");
        assert!(px >= 50.0 + 90.0);
        assert!(px + pw <= 310.0);
        let (sx, sw) = wide.secondary_rect.expect("secondary exe should fit");
        assert!(sx >= px + pw);
        assert!(sx + sw <= 310.0);

        let tight = layout_name_cell_segments(50.0, 120.0, 95.0, Some(80.0), true);
        assert_eq!(tight.primary_rect_w, 95.0);
        if let Some((tpx, tpw)) = tight.tag_rect {
            assert!(tpx + tpw <= 170.0);
        }
        assert!(tight.secondary_rect.is_none());

        let ultra_narrow = layout_name_cell_segments(50.0, 40.0, 140.0, Some(60.0), true);
        assert_eq!(ultra_narrow.primary_rect_w, 40.0);
        assert!(ultra_narrow.tag_rect.is_none());
        assert!(ultra_narrow.secondary_rect.is_none());
    }

    #[test]
    fn gpu_perf_layout_enforces_spacing_and_zero_overlap() {
        for (w, h) in [(900.0, 540.0), (1200.0, 760.0), (1440.0, 900.0)] {
            let right_r = Rect::new(220.0, 44.0, w - 220.0, h - 44.0);
            let px = right_r.x + 26.0;
            let pw = right_r.w - 52.0;
            let gl = layout_gpu_perf_regions(right_r, px, pw);
            assert!(gl.engines_r.y >= gl.chart_r.y + gl.chart_r.h + 12.0);
            assert!(gl.stats_y >= gl.engines_r.y + gl.engines_r.h + 12.0);
            assert!(gl.stats_y + 58.0 <= right_r.y + right_r.h);
        }
    }

    #[test]
    fn drawer_three_tabs_hit_test_and_reset_scroll_on_switch()
    -> Result<(), Box<dyn std::error::Error>> {
        use velt_core::{SystemSnapshot, SystemSummary};
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        // SAFETY: CreateWindowExW creates a temporary hidden STATIC popup window for offscreen UI testing.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiDrawerTabsTest"),
                WS_POPUP,
                0,
                0,
                1200,
                760,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            let pid = std::process::id();
            state.selected_pid = Some(pid);
            let mut snap = SystemSnapshot {
                timestamp_ms: 1_000,
                summary: SystemSummary::default(),
                processes: vec![],
                ports: Vec::new(),
            };
            snap.processes.push(velt_core::ProcessSample {
                pid,
                ppid: 4,
                name: "velt.exe".to_owned(),
                group: velt_core::ProcessGroup::App,
                cpu_percent: 1.0,
                private_working_set: 10 * 1024 * 1024,
                disk_bytes_per_sec: 0,
                net_bps: 0,
                threads: 4,
                handles: 32,
                priority_base: 8,
                is_suspended: false,
                session_id: 1,
                commit_bytes: 10 * 1024 * 1024,
                kernel_percent: 0.2,
                user_percent: 0.8,
                read_total_bytes: 0,
                write_total_bytes: 0,
                create_time: 100,
                exe_path: Arc::from(""),
                file_description: Arc::from(""),
                window_title: String::new(),
                subprocess_role: String::new(),
                semantic_tag: String::new(),
                user: Arc::from(""),
                arch: "x64".to_owned(),
                integrity: "中".to_owned(),
                is_efficiency_mode: false,
                is_hung: false,
                has_visible_window: false,
                category: velt_core::ProcessCategory::Background,
                gpu_percent: 0.0,
            });
            state.apply_snapshot(Arc::new(snap));

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(1200, 760, 96);
            ui.drawer_open = true;
            ui.drawer_progress = 1.0;
            ui.drawer_scroll_offset = 120.0;
            ui.drawer_scroll_target = 120.0;
            ui.paint(hwnd, &state);

            let tab_regions: Vec<_> = ui
                .hit_regions
                .iter()
                .filter_map(|r| match r.action {
                    UiAction::SetDrawerTab(dt) => Some((dt, r.rect)),
                    _ => None,
                })
                .collect();
            assert_eq!(tab_regions.len(), 3);
            assert_eq!(tab_regions[0].0, DrawerTab::Overview);
            assert_eq!(tab_regions[1].0, DrawerTab::Modules);
            assert_eq!(tab_regions[2].0, DrawerTab::ThreadsHandles);

            for (dt, rect) in &tab_regions {
                let hit = ui.hit_test(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                assert_eq!(hit, UiAction::SetDrawerTab(*dt));
            }

            ui.reset_drawer_scroll();
            assert_eq!(ui.drawer_scroll_offset, 0.0);
            assert_eq!(ui.drawer_scroll_target, 0.0);
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn category_header_hit_regions_and_group_toggle_work() -> Result<(), Box<dyn std::error::Error>>
    {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        // SAFETY: STATIC is built in; this test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiCategoryHitTest"),
                WS_POPUP,
                0,
                0,
                1200,
                760,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            let mut snap = velt_core::SystemSnapshot {
                timestamp_ms: 1_000,
                summary: velt_core::SystemSummary::default(),
                processes: Vec::new(),
                ports: Vec::new(),
            };
            let mut app_proc = velt_core::ProcessSample {
                pid: 1001,
                ppid: 4,
                name: "Code.exe".to_owned(),
                group: velt_core::ProcessGroup::App,
                cpu_percent: 2.0,
                private_working_set: 200 * 1024 * 1024,
                disk_bytes_per_sec: 0,
                net_bps: 0,
                threads: 4,
                handles: 32,
                priority_base: 8,
                is_suspended: false,
                session_id: 1,
                commit_bytes: 200 * 1024 * 1024,
                kernel_percent: 0.2,
                user_percent: 1.8,
                read_total_bytes: 0,
                write_total_bytes: 0,
                create_time: 100,
                exe_path: Arc::from(r"C:\Program Files\Code.exe"),
                file_description: Arc::from("Visual Studio Code"),
                window_title: "Code".to_owned(),
                subprocess_role: String::new(),
                semantic_tag: String::new(),
                user: Arc::from("User"),
                arch: "x64".to_owned(),
                integrity: "中".to_owned(),
                is_efficiency_mode: false,
                is_hung: false,
                has_visible_window: true,
                category: velt_core::ProcessCategory::App,
                gpu_percent: 0.0,
            };
            let bg_proc = velt_core::ProcessSample {
                pid: 1002,
                name: "node.exe".to_owned(),
                group: velt_core::ProcessGroup::Background,
                window_title: String::new(),
                has_visible_window: false,
                category: velt_core::ProcessCategory::Background,
                ..app_proc.clone()
            };
            let sys_proc = velt_core::ProcessSample {
                pid: 1003,
                name: "svchost.exe".to_owned(),
                group: velt_core::ProcessGroup::System,
                window_title: String::new(),
                has_visible_window: false,
                category: velt_core::ProcessCategory::Windows,
                ..app_proc.clone()
            };
            app_proc.private_working_set = 300 * 1024 * 1024;
            snap.processes.push(app_proc);
            snap.processes.push(bg_proc);
            snap.processes.push(sys_proc);
            state.apply_snapshot(Arc::new(snap));

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(1200, 760, 96);
            ui.set_active_tab(ActiveTab::Processes);
            ui.paint(hwnd, &state);

            let sys_filter_btn = ui
                .hit_regions
                .iter()
                .find(|h| h.action == UiAction::SetFilter(ProcessFilter::System))
                .map(|h| h.rect)
                .ok_or("missing SetFilter(System) hit region")?;
            assert_eq!(
                ui.hit_test(
                    sys_filter_btn.x + sys_filter_btn.w * 0.5,
                    sys_filter_btn.y + sys_filter_btn.h * 0.5
                ),
                UiAction::SetFilter(ProcessFilter::System)
            );

            let app_hdr = ui
                .hit_regions
                .iter()
                .find(|h| h.action == UiAction::ToggleCategory(velt_core::ProcessCategory::App))
                .map(|h| h.rect)
                .ok_or("missing App category header hit region")?;
            assert_eq!(
                ui.hit_test(app_hdr.x + 20.0, app_hdr.y + app_hdr.h * 0.5),
                UiAction::ToggleCategory(velt_core::ProcessCategory::App)
            );
            state.toggle_category_collapsed(velt_core::ProcessCategory::App);
            ui.paint(hwnd, &state);
            assert!(ui.cached_proc_items.iter().all(|i| i.row.pid != 1001));

            state.filter = ProcessFilter::System;
            ui.paint(hwnd, &state);
            assert_eq!(ui.cached_proc_items.len(), 2);
            assert_eq!(ui.cached_proc_items[1].row.pid, 1003);
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn grouped_process_list_scroll_bounds_culling_and_height_consistency()
    -> Result<(), Box<dyn std::error::Error>> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

        // SAFETY: STATIC is built in; this test owns this hidden window.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                windows::core::w!("STATIC"),
                windows::core::w!("VeltUiGroupedScrollTest"),
                WS_POPUP,
                0,
                0,
                1200,
                760,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut state = AppState::new();
            let mut processes = Vec::new();
            for i in 0..80u32 {
                let category = match i % 3 {
                    0 => velt_core::ProcessCategory::App,
                    1 => velt_core::ProcessCategory::Background,
                    _ => velt_core::ProcessCategory::Windows,
                };
                let group = match category {
                    velt_core::ProcessCategory::App => velt_core::ProcessGroup::App,
                    velt_core::ProcessCategory::Background => velt_core::ProcessGroup::Background,
                    velt_core::ProcessCategory::Windows => velt_core::ProcessGroup::System,
                };
                processes.push(velt_core::ProcessSample {
                    pid: 1000 + i,
                    ppid: 4,
                    name: format!("proc_{i:02}.exe"),
                    group,
                    cpu_percent: 1.0,
                    private_working_set: (100 - i) as u64 * 1024 * 1024,
                    disk_bytes_per_sec: 0,
                    net_bps: 0,
                    threads: 2,
                    handles: 10,
                    priority_base: 8,
                    is_suspended: false,
                    session_id: 1,
                    commit_bytes: (100 - i) as u64 * 1024 * 1024,
                    kernel_percent: 0.2,
                    user_percent: 0.8,
                    read_total_bytes: 0,
                    write_total_bytes: 0,
                    create_time: 100,
                    exe_path: Arc::from(""),
                    file_description: Arc::from(""),
                    window_title: String::new(),
                    subprocess_role: String::new(),
                    semantic_tag: String::new(),
                    user: Arc::from("User"),
                    arch: "x64".to_owned(),
                    integrity: "中".to_owned(),
                    is_efficiency_mode: false,
                    is_hung: false,
                    has_visible_window: category == velt_core::ProcessCategory::App,
                    category,
                    gpu_percent: 0.0,
                });
            }
            state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
                timestamp_ms: 1_000,
                summary: velt_core::SystemSummary::default(),
                processes,
                ports: Vec::new(),
            }));

            let mut ui = VeltUi::new(96)?;
            ui.set_render_preference(RenderPreference::Software);
            ui.resize(1200, 760, 96);
            ui.set_active_tab(ActiveTab::Processes);
            ui.paint(hwnd, &state);

            let total_items = ui.cached_proc_items.len();
            assert_eq!(total_items, 83);
            let stride = ui.row_height() + 1.0;
            assert!((ui.list_content_h - (total_items as f32 * stride + 8.0)).abs() < 0.01);

            // Culling: only visible rows in the viewport emit rclick_regions, not all 80 processes.
            let visible_max = ((ui.list_viewport.h / stride).ceil() as usize) + 2;
            assert!(ui.rclick_regions.len() <= visible_max);
            assert!(ui.rclick_regions.len() < 30);

            // Scroll to the bottom and verify clamping and last row visibility.
            let max_scroll = (ui.list_content_h - ui.list_viewport.h).max(0.0);
            assert!(max_scroll > 0.0);
            assert!(ui.scroll_to_edge(true, 0));
            assert!((ui.scroll_offset - max_scroll).abs() < 0.01);
            assert_eq!(ui.scroll_offset, ui.scroll_target);
            ui.paint(hwnd, &state);
            assert!(ui.rclick_regions.len() <= visible_max);
            assert!(
                ui.rclick_regions
                    .iter()
                    .all(|reg| reg.rect.y + reg.rect.h >= ui.list_viewport.y
                        && reg.rect.y <= ui.list_viewport.y + ui.list_viewport.h)
            );

            // Collapsing a category shrinks list_content_h and clamps scroll_offset cleanly.
            state.toggle_category_collapsed(velt_core::ProcessCategory::Background);
            ui.paint(hwnd, &state);
            let collapsed_items = ui.cached_proc_items.len();
            assert!(collapsed_items < total_items);
            assert!((ui.list_content_h - (collapsed_items as f32 * stride + 8.0)).abs() < 0.01);
            let new_max = (ui.list_content_h - ui.list_viewport.h).max(0.0);
            assert!(ui.scroll_offset <= new_max + 0.01);
            Ok(())
        })();
        // SAFETY: all rendering has finished; this test owns hwnd.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        result
    }

    #[test]
    fn refresh_anchors_scroll_to_top_visible_row() -> windows_core::Result<()> {
        let mut state = AppState::new();
        state.mode = velt_state::ViewMode::Pro;
        state.sort = velt_state::SortColumn::Cpu;
        state.sort_asc = false;
        let make_proc = |pid: u32, cpu: f32| velt_core::ProcessSample {
            pid,
            ppid: 4,
            name: format!("proc-{pid}.exe"),
            group: velt_core::ProcessGroup::Background,
            cpu_percent: cpu,
            private_working_set: 1024,
            disk_bytes_per_sec: 0,
            net_bps: 0,
            threads: 2,
            handles: 10,
            priority_base: 8,
            is_suspended: false,
            session_id: 1,
            commit_bytes: 1024,
            kernel_percent: 0.0,
            user_percent: cpu,
            read_total_bytes: 0,
            write_total_bytes: 0,
            create_time: pid as i64 * 10,
            exe_path: Arc::from(""),
            file_description: Arc::from(""),
            window_title: String::new(),
            subprocess_role: String::new(),
            semantic_tag: String::new(),
            user: Arc::from("User"),
            arch: "x64".to_owned(),
            integrity: "中".to_owned(),
            is_efficiency_mode: false,
            is_hung: false,
            has_visible_window: false,
            category: velt_core::ProcessCategory::Background,
            gpu_percent: 0.0,
        };
        let processes: Vec<_> = (1..=40).map(|i| make_proc(i, (41 - i) as f32)).collect();
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 1_000,
            summary: velt_core::SystemSummary::default(),
            processes,
            ports: Vec::new(),
        }));

        let mut ui = VeltUi::new(96)?;
        ui.list_viewport = Rect::new(200.0, 100.0, 600.0, 300.0);
        ui.set_active_tab(ActiveTab::Processes);
        ui.prepare_process_items(&state);
        let stride = ui.row_height() + 1.0;
        ui.scroll_offset = 10.0 * stride;
        ui.scroll_target = 10.0 * stride;
        let anchored_pid = ui.cached_proc_items[10].row.pid;

        // Reorder snapshot so anchored_pid moves down by 3 rows.
        let mut processes2: Vec<_> = (1..=40)
            .map(|i| {
                let cpu = if i == anchored_pid - 1 || i == anchored_pid - 2 || i == anchored_pid - 3
                {
                    1.0
                } else {
                    (41 - i) as f32
                };
                make_proc(i, cpu)
            })
            .collect();
        processes2.push(make_proc(100, 99.0));
        processes2.push(make_proc(101, 98.0));
        processes2.push(make_proc(102, 97.0));
        processes2.push(make_proc(103, 96.0));
        processes2.push(make_proc(104, 95.0));
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 2_000,
            summary: velt_core::SystemSummary::default(),
            processes: processes2,
            ports: Vec::new(),
        }));

        ui.prepare_process_items(&state);
        let new_top_idx = (ui.scroll_offset / stride).floor() as usize;
        assert_eq!(ui.cached_proc_items[new_top_idx].row.pid, anchored_pid);
        Ok(())
    }
}
