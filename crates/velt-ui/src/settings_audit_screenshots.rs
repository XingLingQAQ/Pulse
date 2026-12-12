//! Offscreen Direct2D + WIC screenshot generator for visual verification of the
//! redesigned 6-section Settings page (`#[ignore]`d by default).
//!
//! Run manually with:
//! `cargo test -p velt-ui --lib render_settings_audit_screenshots -- --ignored --nocapture`

use std::path::{Path, PathBuf};
use std::sync::Arc;

use velt_core::{
    GpuAdapterSample, PriorityClass, RuleAction, SystemSnapshot, SystemSummary, WatchdogRule,
};
use velt_state::AppState;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA,
    IWICImagingFactory, WICBitmapCacheOnLoad, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows_core::PCWSTR;

use crate::pill::PillStyle;
use crate::{ActiveTab, VeltUi};

const WIDTH: u32 = 1440;
const HEIGHT: u32 = 860;
const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Paired with a successful CoInitializeEx call on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn build_realistic_state() -> AppState {
    let mut state = AppState::default();
    let cpu_series = [
        15.0, 17.0, 18.5, 21.0, 19.0, 16.5, 17.5, 20.0, 22.0, 18.0, 17.0, 19.5, 21.5, 19.0, 18.0,
        17.5, 19.0, 20.5, 18.5, 17.0,
    ];
    let total_mem: u64 = 32 * 1024 * 1024 * 1024;
    let used_mem: u64 = 15_215_000_000; // ~14.17 GiB / 44.3%
    for (idx, &cpu) in cpu_series.iter().enumerate() {
        let snap = SystemSnapshot {
            timestamp_ms: 1_765_000_000_000 + (idx as u64) * 1000,
            summary: SystemSummary {
                total_cpu_percent: cpu,
                memory_used_bytes: used_mem,
                memory_total_bytes: total_mem,
                memory_committed_bytes: 18_400_000_000,
                memory_commit_limit_bytes: 36_800_000_000,
                memory_compressed_bytes: Some(1_120_000_000),
                disk_active_available: true,
                disk_throughput_available: true,
                disk_active_percent: 4.5,
                disk_total_bytes_per_sec: 12_400_000,
                disks: Vec::new(),
                net_rx_bytes_per_sec: 1_887_436, // ~1.8 MB/s
                net_tx_bytes_per_sec: 241_664,   // ~236 KB/s
                cpu_name: "AMD Ryzen 9 9950X 16-Core Processor".to_owned(),
                cpu_mhz: 4300,
                net_adapter_name: "Intel(R) Ethernet Controller I226-V".to_owned(),
                net_adapters: Vec::new(),
                active_net_adapter_luid: None,
                net_link_speed_bps: 2_500_000_000,
                process_net_access_denied: false,
                process_count: 186,
                thread_count: 2940,
                handle_count: 118_420,
                logical_cpus: 32,
                per_core_cpu: vec![cpu; 32],
                gpu_name: "NVIDIA GeForce RTX 4080 SUPER".to_owned(),
                gpu_vram_total_bytes: 16 * 1024 * 1024 * 1024,
                gpu_vram_used_bytes: 3_600_000_000,
                gpu_shared_vram_used_bytes: 420_000_000,
                gpu_utilization_percent: 14.0,
                gpus: vec![GpuAdapterSample {
                    luid: 1,
                    name: "NVIDIA GeForce RTX 4080 SUPER".to_owned(),
                    vendor_id: 0x10DE,
                    utilization_percent: 14.0,
                    vram_used_bytes: 3_600_000_000,
                    vram_total_bytes: 16 * 1024 * 1024 * 1024,
                    shared_vram_used_bytes: 420_000_000,
                    engine_3d: 14.0,
                    engine_copy: 2.0,
                    engine_video_encode: 0.0,
                    engine_video_decode: 3.0,
                    temp_celsius: Some(51),
                    power_watts: Some(46.0),
                }],
                gpu_process_engines: Vec::new(),
                npus: Vec::new(),
                self_private_bytes: 28 * 1024 * 1024,
                uptime_secs: 18_540,
                telemetry_pending: false,
            },
            processes: Vec::new(),
            ports: Vec::new(),
        };
        state.apply_snapshot(Arc::new(snap));
    }
    state
}

fn build_sample_rules() -> Vec<WatchdogRule> {
    vec![
        WatchdogRule {
            id: 1,
            process_pattern: "chrome.exe".to_owned(),
            action: RuleAction::EcoQoS(true),
            enabled: true,
        },
        WatchdogRule {
            id: 2,
            process_pattern: "Code.exe".to_owned(),
            action: RuleAction::Priority(PriorityClass::AboveNormal),
            enabled: true,
        },
        WatchdogRule {
            id: 3,
            process_pattern: "rust-analyzer.exe".to_owned(),
            action: RuleAction::MemoryAlertMb(4096),
            enabled: true,
        },
    ]
}

fn render_frame_to_png(
    wic: &IWICImagingFactory,
    ui: &mut VeltUi,
    state: &AppState,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    // SAFETY: WIC factory and D2D factory are initialized on this STA thread and live for this call.
    let (wic_bmp, rt) = unsafe {
        let wic_bmp = wic.CreateBitmap(
            WIDTH,
            HEIGHT,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnLoad,
        )?;
        let rt = ui
            .painter
            .d2d_factory()
            .CreateWicBitmapRenderTarget(&wic_bmp, &props)?;
        (wic_bmp, rt)
    };

    ui.paint_offscreen(rt, WIDTH, HEIGHT, state)?;

    let mut wide_path: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: WIC stream, encoder, frame, and bitmap are created on this STA thread and committed in order.
    unsafe {
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(wide_path.as_mut_ptr()), GENERIC_WRITE_ACCESS)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.expect("WIC PNG encoder frame");
        frame.Initialize(None)?;
        frame.SetSize(WIDTH, HEIGHT)?;
        let mut fmt = GUID_WICPixelFormat32bppPBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WriteSource(&wic_bmp, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

fn output_dir() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(&manifest_dir)
        .join("target")
        .join("settings_audit")
}

#[test]
#[ignore = "Manual offscreen Direct2D+WIC visual audit screenshot generator"]
fn render_settings_audit_screenshots() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: STA COM initialization paired with ComGuard drop on this test thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _com = ComGuard(hr.is_ok());

    // SAFETY: COM is initialized on this thread; CLSID_WICImagingFactory is a standard system class.
    let wic: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };

    let out_dir = output_dir();
    std::fs::create_dir_all(&out_dir)?;

    let state = build_realistic_state();
    let mut ui = VeltUi::new(96)?;
    ui.active_tab = ActiveTab::Settings;
    ui.tab_fade = 1.0;
    ui.floating_pill_enabled = true;
    ui.rules = build_sample_rules();

    // 01: 外观与排版
    ui.settings_category = 0;
    ui.list_scroll.reset();
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("01_appearance.png"))?;

    // 02-05: 桌面浮窗 (4 styles at top)
    ui.settings_category = 1;
    for (style, filename) in [
        (PillStyle::Compact, "02_float_capsule.png"),
        (PillStyle::Card, "03_float_panel.png"),
        (PillStyle::Micro, "04_float_bar.png"),
        (PillStyle::Ring, "05_float_ring.png"),
    ] {
        ui.floating_pill_style = style as u8;
        ui.list_scroll.reset();
        render_frame_to_png(&wic, &mut ui, &state, &out_dir.join(filename))?;
    }

    // 06: 桌面浮窗 (scrolled down to bottom: 4 cards + surface + metrics + interactions)
    ui.floating_pill_style = PillStyle::Ring as u8;
    let max_scroll = ui.list_scroll.max_scroll();
    ui.list_scroll.offset = max_scroll;
    ui.list_scroll.target = max_scroll;
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("06_float_bottom.png"))?;

    // 07: 状态栏与托盘
    ui.settings_category = 2;
    ui.list_scroll.reset();
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("07_taskbar_tray.png"))?;

    // 08: 监控与自动化 (top)
    ui.settings_category = 3;
    ui.list_scroll.reset();
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("08_monitor_top.png"))?;

    // 09: 监控与自动化 (bottom with Watchdog rules)
    let monitor_max = ui.list_scroll.max_scroll();
    ui.list_scroll.offset = monitor_max;
    ui.list_scroll.target = monitor_max;
    render_frame_to_png(
        &wic,
        &mut ui,
        &state,
        &out_dir.join("09_monitor_bottom.png"),
    )?;

    // 10: 快捷键与交互
    ui.settings_category = 4;
    ui.list_scroll.reset();
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("10_hotkeys.png"))?;

    // 11: 系统与配置
    ui.settings_category = 5;
    ui.list_scroll.reset();
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("11_system.png"))?;

    println!("Rendered 11 screenshots to {}", out_dir.display());
    Ok(())
}

#[test]
#[ignore = "Manual offscreen Direct2D+WIC round3 audit screenshot generator"]
fn render_round3_audit_screenshots() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: STA COM initialization paired with ComGuard drop on this test thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _com = ComGuard(hr.is_ok());

    // SAFETY: COM is initialized on this thread; CLSID_WICImagingFactory is a standard system class.
    let wic: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };

    let out_dir = output_dir().with_file_name("audit_round3");
    std::fs::create_dir_all(&out_dir)?;

    let state = build_realistic_state();
    let mut ui = VeltUi::new(96)?;
    ui.tab_fade = 1.0;
    ui.floating_pill_enabled = true;
    ui.rules = build_sample_rules();

    // Compute a Unix timestamp whose local HH:MM:SS is exactly 01:50:42
    let target_hms: i64 = 3600 + 50 * 60 + 42;
    let base_day: i64 = 1_765_497_600; // 2026-12-12 00:00:00 UTC
    let offset = velt_core::local_utc_offset_secs(base_day as u64);
    let last_check_ts = (base_day + target_hms - offset) as u64;

    ui.last_update_check = Some(last_check_ts);
    ui.update_status = crate::UpdateStatus::Available {
        latest_tag: "v0.2.9".to_owned(),
        html_url: "https://github.com/XingLingQAQ/Velt/releases/tag/v0.2.9".to_owned(),
        download_url: Some(
            "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.9/velt-v0.2.9-x64.exe"
                .to_owned(),
        ),
        summary: "优化版本与更新中心及启动自动检测 · 还原轻盈空心侧边栏图标与任务栏胶囊样式"
            .to_owned(),
        asset_size_bytes: Some(5_033_164), // 4.8 MB
        published_at: Some("2026-12-12T01:40:00Z".to_owned()),
        prerelease: Some(false),
        skipped: false,
    };

    // 01: 设置页 系统与配置 (scrolled to bottom so 版本与更新中心 card is in full view)
    ui.active_tab = ActiveTab::Settings;
    ui.settings_category = 5;
    ui.update_popup_visible = false;
    ui.list_scroll.reset();
    // First frame computes scroll bounds, then scroll to bottom
    render_frame_to_png(
        &wic,
        &mut ui,
        &state,
        &out_dir.join("01_update_center_available.png"),
    )?;
    let max_scroll = ui.list_scroll.max_scroll();
    ui.list_scroll.offset = max_scroll;
    ui.list_scroll.target = max_scroll;
    render_frame_to_png(
        &wic,
        &mut ui,
        &state,
        &out_dir.join("01_update_center_available.png"),
    )?;

    // 02: 主窗口右下角展示「发现 Velt 新版本」弹窗
    ui.active_tab = ActiveTab::Performance;
    ui.update_popup_visible = true;
    ui.list_scroll.reset();
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("02_update_popup.png"))?;

    // 03: 完整展示左侧侧边栏（核验「服务」原样与「占用与端口」「内存清理」「设置」空心细线条）
    ui.active_tab = ActiveTab::Performance;
    ui.update_popup_visible = false;
    ui.list_scroll.reset();
    render_frame_to_png(&wic, &mut ui, &state, &out_dir.join("03_sidebar_icons.png"))?;

    println!(
        "Rendered 3 round3 audit screenshots to {}",
        out_dir.display()
    );
    Ok(())
}

fn save_wic_bitmap_png(
    wic: &IWICImagingFactory,
    wic_bmp: &windows::Win32::Graphics::Imaging::IWICBitmap,
    width_px: u32,
    height_px: u32,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut wide_path: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: WIC stream, encoder, frame, and bitmap are created on this STA thread and committed in order.
    unsafe {
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(wide_path.as_mut_ptr()), GENERIC_WRITE_ACCESS)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.expect("WIC PNG encoder frame");
        frame.Initialize(None)?;
        frame.SetSize(width_px, height_px)?;
        let mut fmt = GUID_WICPixelFormat32bppPBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WriteSource(wic_bmp, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

fn render_taskbar_sheet_png(
    wic: &IWICImagingFactory,
    dark: bool,
    theme: crate::theme::Theme,
    configs: &[crate::pill::TaskbarDisplayConfig],
    metrics: crate::pill::PillMetrics,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::painter::{Painter, Rect};
    use crate::pill::{draw_taskbar_capsule_widget, taskbar_dimensions};
    use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

    let dpi: u32 = 192; // 2x HiDPI for crisp pixel-level inspection
    let scale = dpi as f32 / 96.0;
    let pad_x = 24.0_f32;
    let pad_y = 18.0_f32;
    let row_gap = 14.0_f32;

    let mut max_w = 0.0_f32;
    let mut total_h = pad_y * 2.0;
    for (idx, cfg) in configs.iter().enumerate() {
        let (w, h) = taskbar_dimensions(cfg, metrics.gpu_pct.is_some(), metrics.disk_pct.is_some());
        max_w = max_w.max(w);
        total_h += h;
        if idx > 0 {
            total_h += row_gap;
        }
    }
    let dip_w = (max_w + pad_x * 2.0).ceil();
    let dip_h = total_h.ceil();
    let px_w = (dip_w * scale).round() as u32;
    let px_h = (dip_h * scale).round() as u32;

    let mut painter = Painter::new(dpi, 100)?;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi as f32,
        dpiY: dpi as f32,
        ..Default::default()
    };
    // SAFETY: WIC factory and D2D factory are initialized on this STA thread.
    let (wic_bmp, rt) = unsafe {
        let wic_bmp = wic.CreateBitmap(
            px_w,
            px_h,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnLoad,
        )?;
        let rt = painter
            .d2d_factory()
            .CreateWicBitmapRenderTarget(&wic_bmp, &props)?;
        (wic_bmp, rt)
    };

    let bg = if dark {
        D2D1_COLOR_F {
            r: 0.11,
            g: 0.11,
            b: 0.12,
            a: 1.0,
        }
    } else {
        D2D1_COLOR_F {
            r: 0.945,
            g: 0.953,
            b: 0.965,
            a: 1.0,
        }
    };
    painter.begin_offscreen(rt, px_w, px_h, bg)?;
    let mut text_buf = String::with_capacity(96);
    let mut y = pad_y;
    for cfg in configs {
        let (w, h) = taskbar_dimensions(cfg, metrics.gpu_pct.is_some(), metrics.disk_pct.is_some());
        draw_taskbar_capsule_widget(
            &painter,
            &theme,
            Rect::new(pad_x, y, w, h),
            cfg,
            metrics,
            metrics.cpu_pct,
            metrics.mem_pct,
            &mut text_buf,
            false,
        );
        y += h + row_gap;
    }
    painter.end_offscreen()?;
    save_wic_bitmap_png(wic, &wic_bmp, px_w, px_h, path)
}

#[test]
#[ignore = "Manual offscreen Direct2D+WIC taskbar capsule & Lucide sidebar audit screenshots"]
fn render_taskbar_and_sidebar_audit_screenshots() -> Result<(), Box<dyn std::error::Error>> {
    use crate::pill::{PillMetrics, TaskbarDisplayConfig};
    use crate::theme::Theme;
    use velt_core::{METRIC_ALL_MASK, MonitorMetrics, TaskbarLayoutMode};

    // SAFETY: STA COM initialization paired with ComGuard drop on this test thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _com = ComGuard(hr.is_ok());

    // SAFETY: COM is initialized on this thread; CLSID_WICImagingFactory is a standard system class.
    let wic: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };

    let out_dir = output_dir().with_file_name("audit_taskbar");
    std::fs::create_dir_all(&out_dir)?;

    let metrics = PillMetrics {
        cpu_pct: 8.0,
        mem_pct: 61.0,
        mem_used_bytes: 19_500_000_000,
        rx_bps: 1_887_436, // 1.8M
        tx_bps: 241_664,   // 236K
        gpu_pct: Some(14.0),
        npu_pct: None,
        disk_pct: Some(5.0),
        temp_celsius: Some(51),
        cpu_spark: [8.0; 16],
    };

    // 01: Light default (CPU + MEM + NET) across CompactSingle, DualRow, SplitDual at 2x DPI
    render_taskbar_sheet_png(
        &wic,
        false,
        Theme::light(),
        &[
            TaskbarDisplayConfig {
                metrics: MonitorMetrics::DEFAULT_TASKBAR,
                layout_mode: TaskbarLayoutMode::CompactSingle,
                dark_taskbar: false,
                ..Default::default()
            },
            TaskbarDisplayConfig {
                metrics: MonitorMetrics::DEFAULT_TASKBAR,
                layout_mode: TaskbarLayoutMode::DualRow,
                dark_taskbar: false,
                ..Default::default()
            },
            TaskbarDisplayConfig {
                metrics: MonitorMetrics::DEFAULT_TASKBAR,
                layout_mode: TaskbarLayoutMode::SplitDual,
                dark_taskbar: false,
                ..Default::default()
            },
        ],
        metrics,
        &out_dir.join("01_taskbar_capsule_light.png"),
    )?;

    // 02: Light full metrics (CPU + MEM + NET + GPU + DISK + tray preview) at 2x DPI
    render_taskbar_sheet_png(
        &wic,
        false,
        Theme::light(),
        &[
            TaskbarDisplayConfig {
                metrics: MonitorMetrics::from_bits(METRIC_ALL_MASK),
                layout_mode: TaskbarLayoutMode::CompactSingle,
                show_tray_preview: true,
                dark_taskbar: false,
                ..Default::default()
            },
            TaskbarDisplayConfig {
                metrics: MonitorMetrics::from_bits(METRIC_ALL_MASK),
                layout_mode: TaskbarLayoutMode::SplitDual,
                show_tray_preview: true,
                dark_taskbar: false,
                ..Default::default()
            },
        ],
        metrics,
        &out_dir.join("02_taskbar_capsule_full.png"),
    )?;

    // 03: Dark theme (default + full metrics) at 2x DPI
    render_taskbar_sheet_png(
        &wic,
        true,
        Theme::dark(),
        &[
            TaskbarDisplayConfig {
                metrics: MonitorMetrics::DEFAULT_TASKBAR,
                layout_mode: TaskbarLayoutMode::CompactSingle,
                dark_taskbar: true,
                ..Default::default()
            },
            TaskbarDisplayConfig {
                metrics: MonitorMetrics::from_bits(METRIC_ALL_MASK),
                layout_mode: TaskbarLayoutMode::CompactSingle,
                show_tray_preview: true,
                dark_taskbar: true,
                ..Default::default()
            },
        ],
        metrics,
        &out_dir.join("03_taskbar_capsule_dark.png"),
    )?;

    // 04: High-res 2x closeup of left sidebar showing VeltLogo + all 8 Lucide 24x24 icons (incl. bottom Settings)
    {
        let dpi: u32 = 192;
        let px_w: u32 = 460; // 230 DIP at 2x
        let px_h: u32 = 1040; // 520 DIP at 2x (includes bottom Settings button)
        let state = build_realistic_state();
        let mut ui = VeltUi::new(dpi)?;
        ui.tab_fade = 1.0;
        ui.active_tab = ActiveTab::Performance;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi as f32,
            dpiY: dpi as f32,
            ..Default::default()
        };
        // SAFETY: WIC factory and D2D factory are initialized on this STA thread.
        let (wic_bmp, rt) = unsafe {
            let wic_bmp = wic.CreateBitmap(
                px_w,
                px_h,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )?;
            let rt = ui
                .painter
                .d2d_factory()
                .CreateWicBitmapRenderTarget(&wic_bmp, &props)?;
            (wic_bmp, rt)
        };
        ui.paint_offscreen(rt, px_w / 2, px_h / 2, &state)?;
        save_wic_bitmap_png(
            &wic,
            &wic_bmp,
            px_w,
            px_h,
            &out_dir.join("04_sidebar_lucide.png"),
        )?;
    }

    println!(
        "Rendered 4 taskbar & sidebar audit screenshots to {}",
        out_dir.display()
    );
    Ok(())
}
