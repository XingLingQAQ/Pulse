use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP, WM_CLOSE};

use crate::config::{APP_VERSION, DEFAULT_INSTALL_DIR, normalize_install_dir};
use crate::ops::{
    InstallOptions, UninstallOptions, detect_installed_dir, is_installed_at, launch_velt,
    run_install, run_uninstall, schedule_self_delete,
};
use crate::painter::{DrawCtx, PALETTE, Rect, TextStyle, rgba};

pub const WIN_W: f32 = 560.0;
pub const WIN_H: f32 = 420.0;
pub const TITLEBAR_H: f32 = 36.0;

pub const WM_APP_PROGRESS: u32 = WM_APP + 10;
pub const WM_APP_WORK_DONE: u32 = WM_APP + 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    InstallConfig,
    InstallProgress,
    InstallDone,
    UninstallConfirm,
    UninstallProgress,
    UninstallDone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitId {
    Minimize,
    Close,
    PathBox,
    BrowseBtn,
    CheckDesktop,
    CheckStartMenu,
    CheckAutostart,
    CheckTaskmgr,
    PrimaryBtn,
    SecondaryBtn,
    CheckLaunch,
    CheckDeleteData,
}

#[derive(Default)]
pub struct SharedProgress {
    pub fraction: f32,
    pub status: String,
    pub error: Option<String>,
}

pub struct SetupUi {
    pub screen: Screen,
    pub install_dir: String,
    pub path_focused: bool,
    pub desktop_shortcut: bool,
    pub start_menu_shortcut: bool,
    pub autostart: bool,
    pub replace_taskmgr: bool,
    pub launch_after: bool,
    pub delete_user_data: bool,
    pub progress: f32,
    pub status_text: String,
    pub error_text: Option<String>,
    pub hovered: Option<HitId>,
    pub pressed: Option<HitId>,
    pub installed_detected: bool,
    pub shared_progress: Arc<Mutex<SharedProgress>>,
    pub pending_self_delete: bool,
}

impl SetupUi {
    pub fn new(uninstall_mode: bool, cli_dir: Option<String>) -> Self {
        let detected = detect_installed_dir();
        let install_dir = cli_dir
            .or_else(|| detected.clone())
            .unwrap_or_else(|| DEFAULT_INSTALL_DIR.to_string());
        let installed_detected = is_installed_at(&install_dir);
        Self {
            screen: if uninstall_mode {
                Screen::UninstallConfirm
            } else {
                Screen::InstallConfig
            },
            install_dir,
            path_focused: false,
            desktop_shortcut: true,
            start_menu_shortcut: true,
            autostart: false,
            replace_taskmgr: false,
            launch_after: true,
            delete_user_data: false,
            progress: 0.0,
            status_text: String::new(),
            error_text: None,
            hovered: None,
            pressed: None,
            installed_detected,
            shared_progress: Arc::new(Mutex::new(SharedProgress::default())),
            pending_self_delete: false,
        }
    }

    pub fn can_close(&self) -> bool {
        !matches!(
            self.screen,
            Screen::InstallProgress | Screen::UninstallProgress
        )
    }

    pub fn is_uninstall_title(&self) -> bool {
        matches!(
            self.screen,
            Screen::UninstallConfirm | Screen::UninstallProgress | Screen::UninstallDone
        )
    }

    pub fn refresh_installed_flag(&mut self) {
        self.installed_detected = is_installed_at(&self.install_dir);
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<HitId> {
        if rect_minimize().contains(x, y) {
            return Some(HitId::Minimize);
        }
        if rect_close().contains(x, y) {
            return Some(HitId::Close);
        }
        match self.screen {
            Screen::InstallConfig => {
                if rect_path_box().contains(x, y) {
                    return Some(HitId::PathBox);
                }
                if rect_browse_btn().contains(x, y) {
                    return Some(HitId::BrowseBtn);
                }
                if rect_check(0).contains(x, y) {
                    return Some(HitId::CheckDesktop);
                }
                if rect_check(1).contains(x, y) {
                    return Some(HitId::CheckStartMenu);
                }
                if rect_check(2).contains(x, y) {
                    return Some(HitId::CheckAutostart);
                }
                if rect_check(3).contains(x, y) {
                    return Some(HitId::CheckTaskmgr);
                }
                if self.installed_detected && rect_footer_left().contains(x, y) {
                    return Some(HitId::SecondaryBtn);
                }
                if rect_footer_primary().contains(x, y) {
                    return Some(HitId::PrimaryBtn);
                }
                None
            }
            Screen::InstallDone => {
                if self.error_text.is_none() && rect_launch_check().contains(x, y) {
                    return Some(HitId::CheckLaunch);
                }
                if rect_footer_primary().contains(x, y) {
                    return Some(HitId::PrimaryBtn);
                }
                None
            }
            Screen::UninstallConfirm => {
                if rect_delete_data_check().contains(x, y) {
                    return Some(HitId::CheckDeleteData);
                }
                if rect_footer_cancel().contains(x, y) {
                    return Some(HitId::SecondaryBtn);
                }
                if rect_footer_primary().contains(x, y) {
                    return Some(HitId::PrimaryBtn);
                }
                None
            }
            Screen::UninstallDone => {
                if rect_footer_primary().contains(x, y) {
                    return Some(HitId::PrimaryBtn);
                }
                None
            }
            Screen::InstallProgress | Screen::UninstallProgress => None,
        }
    }

    pub fn is_interactive_hit(hit: HitId) -> bool {
        !matches!(hit, HitId::PathBox)
    }

    pub fn on_char(&mut self, ch: char) -> bool {
        if self.screen != Screen::InstallConfig || !self.path_focused {
            return false;
        }
        if ch == '\x08' {
            self.install_dir.pop();
            self.refresh_installed_flag();
            return true;
        }
        if !ch.is_control() && !matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') {
            self.install_dir.push(ch);
            self.refresh_installed_flag();
            return true;
        }
        false
    }

    pub fn set_install_dir(&mut self, dir: &str) {
        self.install_dir = normalize_install_dir(dir);
        self.refresh_installed_flag();
    }

    /// Returns whether the caller should open the folder picker after releasing UI borrows.
    pub fn on_click(&mut self, hwnd: HWND, hit: HitId) -> bool {
        self.path_focused = hit == HitId::PathBox;
        match hit {
            HitId::Minimize => {
                // SAFETY: Minimizes the installer window.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE,
                    );
                }
            }
            HitId::Close => {
                // SAFETY: Closes the installer window.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            HitId::PathBox => {}
            HitId::BrowseBtn => return true,
            HitId::CheckDesktop => self.desktop_shortcut = !self.desktop_shortcut,
            HitId::CheckStartMenu => self.start_menu_shortcut = !self.start_menu_shortcut,
            HitId::CheckAutostart => self.autostart = !self.autostart,
            HitId::CheckTaskmgr => self.replace_taskmgr = !self.replace_taskmgr,
            HitId::CheckLaunch => self.launch_after = !self.launch_after,
            HitId::CheckDeleteData => self.delete_user_data = !self.delete_user_data,
            HitId::SecondaryBtn => match self.screen {
                Screen::InstallConfig => {
                    self.screen = Screen::UninstallConfirm;
                }
                Screen::UninstallConfirm => {
                    // SAFETY: Closes the uninstaller window on cancel.
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                _ => {}
            },
            HitId::PrimaryBtn => match self.screen {
                Screen::InstallConfig => self.start_install(hwnd),
                Screen::InstallDone => {
                    if self.error_text.is_none() && self.launch_after {
                        launch_velt(&self.install_dir);
                    }
                    // SAFETY: Closes window upon completion.
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                Screen::UninstallConfirm => self.start_uninstall(hwnd),
                Screen::UninstallDone => {
                    // SAFETY: Closes window upon completion.
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                _ => {}
            },
        }
        false
    }

    fn start_install(&mut self, hwnd: HWND) {
        self.install_dir = normalize_install_dir(&self.install_dir);
        self.screen = Screen::InstallProgress;
        self.progress = 0.05;
        self.status_text = "正在准备安装...".to_string();
        self.error_text = None;

        let opts = InstallOptions {
            install_dir: self.install_dir.clone(),
            desktop_shortcut: self.desktop_shortcut,
            start_menu_shortcut: self.start_menu_shortcut,
            autostart: self.autostart,
            replace_taskmgr: self.replace_taskmgr,
        };
        let shared = Arc::clone(&self.shared_progress);
        let hwnd_raw = hwnd.0 as usize;

        std::thread::spawn(move || {
            let post = |msg: u32| {
                // SAFETY: Posts progress/completion notification to the UI window handle.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), msg, WPARAM(0), LPARAM(0));
                }
            };
            let result = run_install(&opts, |frac, text| {
                if let Ok(mut guard) = shared.lock() {
                    guard.fraction = frac;
                    guard.status = text.to_string();
                }
                post(WM_APP_PROGRESS);
            });
            if let Ok(mut guard) = shared.lock() {
                guard.error = result.err();
            }
            post(WM_APP_WORK_DONE);
        });
    }

    fn start_uninstall(&mut self, hwnd: HWND) {
        self.install_dir = normalize_install_dir(&self.install_dir);
        self.screen = Screen::UninstallProgress;
        self.progress = 0.05;
        self.status_text = "正在准备卸载...".to_string();
        self.error_text = None;

        let opts = UninstallOptions {
            install_dir: self.install_dir.clone(),
            delete_user_data: self.delete_user_data,
        };
        let shared = Arc::clone(&self.shared_progress);
        let hwnd_raw = hwnd.0 as usize;

        std::thread::spawn(move || {
            let post = |msg: u32| {
                // SAFETY: Posts progress/completion notification to the UI window handle.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), msg, WPARAM(0), LPARAM(0));
                }
            };
            let result = run_uninstall(&opts, |frac, text| {
                if let Ok(mut guard) = shared.lock() {
                    guard.fraction = frac;
                    guard.status = text.to_string();
                }
                post(WM_APP_PROGRESS);
            });
            if let Ok(mut guard) = shared.lock() {
                guard.error = result.err();
            }
            post(WM_APP_WORK_DONE);
        });
    }

    pub fn sync_progress(&mut self) {
        if let Ok(guard) = self.shared_progress.lock() {
            self.progress = guard.fraction;
            if !guard.status.is_empty() {
                self.status_text = guard.status.clone();
            }
        }
    }

    pub fn finish_work(&mut self) {
        if let Ok(mut guard) = self.shared_progress.lock() {
            self.progress = 1.0;
            self.error_text = guard.error.take();
        }
        match self.screen {
            Screen::InstallProgress => self.screen = Screen::InstallDone,
            Screen::UninstallProgress => {
                if self.error_text.is_none() {
                    self.pending_self_delete = true;
                }
                self.screen = Screen::UninstallDone;
            }
            _ => {}
        }
    }

    pub fn on_destroy(&self) {
        if self.pending_self_delete {
            schedule_self_delete(&self.install_dir);
        }
    }

    pub fn render(&self, ctx: &DrawCtx<'_>) {
        ctx.clear(PALETTE.bg);
        self.draw_titlebar(ctx);

        match self.screen {
            Screen::InstallConfig => self.draw_install_config(ctx),
            Screen::InstallProgress => self.draw_progress(ctx, "正在安装 Velt..."),
            Screen::InstallDone => self.draw_install_done(ctx),
            Screen::UninstallConfirm => self.draw_uninstall_confirm(ctx),
            Screen::UninstallProgress => self.draw_progress(ctx, "正在卸载 Velt..."),
            Screen::UninstallDone => self.draw_uninstall_done(ctx),
        }

        // Subtle outer frame border for crisp edges on light wallpapers.
        ctx.stroke_round_rect(
            Rect::new(0.5, 0.5, WIN_W - 1.0, WIN_H - 1.0),
            8.0,
            1.0,
            PALETTE.border,
        );
    }

    fn draw_titlebar(&self, ctx: &DrawCtx<'_>) {
        ctx.draw_velt_logo(Rect::new(16.0, 10.0, 16.0, 16.0));
        let title = if self.is_uninstall_title() {
            format!("Velt 卸载程序 v{APP_VERSION}")
        } else {
            format!("Velt 安装程序 v{APP_VERSION}")
        };
        ctx.draw_text(
            &title,
            Rect::new(40.0, 0.0, 320.0, TITLEBAR_H),
            TextStyle::TitleBar,
            PALETTE.text_2,
        );

        let min_r = rect_minimize();
        if self.pressed == Some(HitId::Minimize) {
            ctx.fill_rect(min_r, PALETTE.secondary_pressed);
        } else if self.hovered == Some(HitId::Minimize) {
            ctx.fill_rect(min_r, PALETTE.secondary_bg);
        }
        ctx.draw_line(
            min_r.x + 15.0,
            min_r.y + 18.0,
            min_r.x + 25.0,
            min_r.y + 18.0,
            1.2,
            PALETTE.text_2,
        );

        let close_r = rect_close();
        let close_hot = self.hovered == Some(HitId::Close) || self.pressed == Some(HitId::Close);
        if self.pressed == Some(HitId::Close) {
            ctx.fill_rect(close_r, PALETTE.danger_hover);
        } else if self.hovered == Some(HitId::Close) {
            ctx.fill_rect(close_r, PALETTE.danger);
        }
        let x_color = if close_hot {
            PALETTE.white
        } else {
            PALETTE.text_2
        };
        ctx.draw_line(
            close_r.x + 15.5,
            close_r.y + 13.5,
            close_r.x + 24.5,
            close_r.y + 22.5,
            1.25,
            x_color,
        );
        ctx.draw_line(
            close_r.x + 24.5,
            close_r.y + 13.5,
            close_r.x + 15.5,
            close_r.y + 22.5,
            1.25,
            x_color,
        );

        ctx.draw_line(0.0, TITLEBAR_H, WIN_W, TITLEBAR_H, 1.0, PALETTE.border);
    }

    fn draw_brand_header(&self, ctx: &DrawCtx<'_>, title: &str, subtitle: &str) {
        ctx.draw_velt_logo(Rect::new(28.0, 56.0, 42.0, 42.0));
        ctx.draw_text(
            title,
            Rect::new(84.0, 54.0, 448.0, 26.0),
            TextStyle::Heading,
            PALETTE.text_1,
        );
        ctx.draw_text(
            subtitle,
            Rect::new(84.0, 81.0, 448.0, 18.0),
            TextStyle::Small,
            PALETTE.text_2,
        );
    }

    fn draw_install_config(&self, ctx: &DrawCtx<'_>) {
        self.draw_brand_header(
            ctx,
            &format!("Velt v{APP_VERSION}"),
            "轻量级 Windows 任务管理器",
        );

        ctx.draw_text(
            "安装位置",
            Rect::new(28.0, 118.0, 120.0, 18.0),
            TextStyle::BodyMedium,
            PALETTE.text_1,
        );

        let path_r = rect_path_box();
        ctx.fill_round_rect(path_r, 6.0, PALETTE.input_bg);
        let path_border = if self.path_focused {
            PALETTE.accent
        } else if self.hovered == Some(HitId::PathBox) {
            PALETTE.border_strong
        } else {
            PALETTE.border
        };
        ctx.stroke_round_rect(
            path_r,
            6.0,
            if self.path_focused { 1.5 } else { 1.0 },
            path_border,
        );
        ctx.draw_text(
            &self.install_dir,
            Rect::new(path_r.x + 12.0, path_r.y, path_r.w - 24.0, path_r.h),
            TextStyle::Body,
            PALETTE.text_1,
        );

        self.draw_secondary_button(ctx, rect_browse_btn(), HitId::BrowseBtn, "浏览...");

        let card_r = Rect::new(28.0, 192.0, 504.0, 134.0);
        ctx.fill_round_rect(card_r, 10.0, PALETTE.card);
        ctx.stroke_round_rect(card_r, 10.0, 1.0, PALETTE.border);
        ctx.draw_text(
            "安装选项",
            Rect::new(44.0, 204.0, 120.0, 18.0),
            TextStyle::Small,
            PALETTE.text_3,
        );

        self.draw_checkbox(
            ctx,
            rect_check(0),
            HitId::CheckDesktop,
            self.desktop_shortcut,
            "创建桌面快捷方式",
        );
        self.draw_checkbox(
            ctx,
            rect_check(1),
            HitId::CheckStartMenu,
            self.start_menu_shortcut,
            "创建开始菜单快捷方式",
        );
        self.draw_checkbox(
            ctx,
            rect_check(2),
            HitId::CheckAutostart,
            self.autostart,
            "开机自动启动",
        );
        self.draw_checkbox(
            ctx,
            rect_check(3),
            HitId::CheckTaskmgr,
            self.replace_taskmgr,
            "设为默认任务管理器",
        );

        if self.installed_detected {
            self.draw_secondary_button(ctx, rect_footer_left(), HitId::SecondaryBtn, "卸载");
            self.draw_primary_button(
                ctx,
                rect_footer_primary(),
                HitId::PrimaryBtn,
                "覆盖更新",
                false,
            );
        } else {
            self.draw_primary_button(
                ctx,
                rect_footer_primary(),
                HitId::PrimaryBtn,
                "立即安装",
                false,
            );
        }
    }

    fn draw_progress(&self, ctx: &DrawCtx<'_>, title: &str) {
        self.draw_brand_header(
            ctx,
            &format!("Velt v{APP_VERSION}"),
            "轻量级 Windows 任务管理器",
        );

        let card_r = Rect::new(28.0, 134.0, 504.0, 152.0);
        ctx.fill_round_rect(card_r, 10.0, PALETTE.card);
        ctx.stroke_round_rect(card_r, 10.0, 1.0, PALETTE.border);

        ctx.draw_text(
            title,
            Rect::new(52.0, 156.0, 456.0, 24.0),
            TextStyle::BodyMedium,
            PALETTE.text_1,
        );
        ctx.draw_text(
            &self.status_text,
            Rect::new(52.0, 186.0, 456.0, 20.0),
            TextStyle::Small,
            PALETTE.text_2,
        );

        let track = Rect::new(52.0, 224.0, 456.0, 8.0);
        ctx.fill_round_rect(track, 4.0, PALETTE.secondary_bg);
        let fill_w = (track.w * self.progress.clamp(0.0, 1.0)).max(8.0);
        ctx.fill_round_rect(
            Rect::new(track.x, track.y, fill_w, track.h),
            4.0,
            PALETTE.accent,
        );

        let pct = format!(
            "{}%",
            (self.progress.clamp(0.0, 1.0) * 100.0).round() as u32
        );
        ctx.draw_text(
            &pct,
            Rect::new(52.0, 242.0, 120.0, 18.0),
            TextStyle::Small,
            PALETTE.text_3,
        );
    }

    fn draw_install_done(&self, ctx: &DrawCtx<'_>) {
        let card_r = Rect::new(28.0, 76.0, 504.0, 210.0);
        ctx.fill_round_rect(card_r, 10.0, PALETTE.card);
        ctx.stroke_round_rect(card_r, 10.0, 1.0, PALETTE.border);

        if let Some(err) = &self.error_text {
            let badge = Rect::new(52.0, 106.0, 36.0, 36.0);
            ctx.fill_round_rect(badge, 18.0, rgba(0xDC2626, 0.12));
            ctx.draw_line(
                badge.x + 12.0,
                badge.y + 12.0,
                badge.x + 24.0,
                badge.y + 24.0,
                2.0,
                PALETTE.danger,
            );
            ctx.draw_line(
                badge.x + 24.0,
                badge.y + 12.0,
                badge.x + 12.0,
                badge.y + 24.0,
                2.0,
                PALETTE.danger,
            );
            ctx.draw_text(
                "安装未能完成",
                Rect::new(102.0, 104.0, 404.0, 26.0),
                TextStyle::Heading,
                PALETTE.text_1,
            );
            ctx.draw_text(
                err,
                Rect::new(102.0, 136.0, 404.0, 72.0),
                TextStyle::Small,
                PALETTE.danger,
            );
        } else {
            let badge = Rect::new(52.0, 106.0, 36.0, 36.0);
            ctx.fill_round_rect(badge, 18.0, rgba(0x16A34A, 0.12));
            ctx.draw_checkmark(badge, 2.2, PALETTE.success);
            ctx.draw_text(
                "安装完成",
                Rect::new(102.0, 104.0, 404.0, 26.0),
                TextStyle::Heading,
                PALETTE.text_1,
            );
            let sub = format!("Velt v{APP_VERSION} 已成功安装到 {}", self.install_dir);
            ctx.draw_text(
                &sub,
                Rect::new(102.0, 136.0, 404.0, 44.0),
                TextStyle::Small,
                PALETTE.text_2,
            );
            self.draw_checkbox(
                ctx,
                rect_launch_check(),
                HitId::CheckLaunch,
                self.launch_after,
                "立即启动 Velt",
            );
        }

        self.draw_primary_button(ctx, rect_footer_primary(), HitId::PrimaryBtn, "完成", false);
    }

    fn draw_uninstall_confirm(&self, ctx: &DrawCtx<'_>) {
        self.draw_brand_header(
            ctx,
            &format!("卸载 Velt v{APP_VERSION}"),
            &format!("安装位置：{}", self.install_dir),
        );

        let card_r = Rect::new(28.0, 132.0, 504.0, 136.0);
        ctx.fill_round_rect(card_r, 10.0, PALETTE.card);
        ctx.stroke_round_rect(card_r, 10.0, 1.0, PALETTE.border);
        ctx.draw_text(
            "卸载将自动恢复默认任务管理器、清理开机自启与快捷方式，并移除安装目录下的程序文件。",
            Rect::new(48.0, 150.0, 464.0, 42.0),
            TextStyle::Small,
            PALETTE.text_2,
        );
        self.draw_checkbox(
            ctx,
            rect_delete_data_check(),
            HitId::CheckDeleteData,
            self.delete_user_data,
            "同时删除 %APPDATA%\\Velt 用户配置与历史记录",
        );

        self.draw_secondary_button(ctx, rect_footer_cancel(), HitId::SecondaryBtn, "取消");
        self.draw_primary_button(
            ctx,
            rect_footer_primary(),
            HitId::PrimaryBtn,
            "开始卸载",
            true,
        );
    }

    fn draw_uninstall_done(&self, ctx: &DrawCtx<'_>) {
        let card_r = Rect::new(28.0, 76.0, 504.0, 180.0);
        ctx.fill_round_rect(card_r, 10.0, PALETTE.card);
        ctx.stroke_round_rect(card_r, 10.0, 1.0, PALETTE.border);

        if let Some(err) = &self.error_text {
            ctx.draw_text(
                "卸载未能完成",
                Rect::new(52.0, 104.0, 456.0, 26.0),
                TextStyle::Heading,
                PALETTE.text_1,
            );
            ctx.draw_text(
                err,
                Rect::new(52.0, 140.0, 456.0, 72.0),
                TextStyle::Small,
                PALETTE.danger,
            );
        } else {
            let badge = Rect::new(52.0, 106.0, 36.0, 36.0);
            ctx.fill_round_rect(badge, 18.0, rgba(0x16A34A, 0.12));
            ctx.draw_checkmark(badge, 2.2, PALETTE.success);
            ctx.draw_text(
                "卸载完成",
                Rect::new(102.0, 104.0, 404.0, 26.0),
                TextStyle::Heading,
                PALETTE.text_1,
            );
            ctx.draw_text(
                "Velt 已从您的设备中安全移除。",
                Rect::new(102.0, 138.0, 404.0, 24.0),
                TextStyle::Small,
                PALETTE.text_2,
            );
        }

        self.draw_primary_button(ctx, rect_footer_primary(), HitId::PrimaryBtn, "完成", false);
    }

    fn draw_checkbox(&self, ctx: &DrawCtx<'_>, rect: Rect, id: HitId, checked: bool, label: &str) {
        let box_r = Rect::new(rect.x, rect.y + (rect.h - 16.0) * 0.5, 16.0, 16.0);
        let hovered = self.hovered == Some(id);
        if checked {
            ctx.fill_round_rect(box_r, 4.0, PALETTE.accent);
            ctx.draw_checkmark(box_r, 1.8, PALETTE.white);
        } else {
            ctx.fill_round_rect(box_r, 4.0, PALETTE.input_bg);
            ctx.stroke_round_rect(
                box_r,
                4.0,
                1.2,
                if hovered {
                    PALETTE.accent
                } else {
                    PALETTE.border_strong
                },
            );
        }
        ctx.draw_text(
            label,
            Rect::new(rect.x + 24.0, rect.y, rect.w - 24.0, rect.h),
            TextStyle::Body,
            PALETTE.text_1,
        );
    }

    fn draw_primary_button(
        &self,
        ctx: &DrawCtx<'_>,
        rect: Rect,
        id: HitId,
        label: &str,
        danger: bool,
    ) {
        let bg = if danger {
            if self.pressed == Some(id) || self.hovered == Some(id) {
                PALETTE.danger_hover
            } else {
                PALETTE.danger
            }
        } else if self.pressed == Some(id) {
            PALETTE.accent_pressed
        } else if self.hovered == Some(id) {
            PALETTE.accent_hover
        } else {
            PALETTE.accent
        };
        ctx.fill_round_rect(rect, 7.0, bg);
        ctx.draw_text(label, rect, TextStyle::Button, PALETTE.white);
    }

    fn draw_secondary_button(&self, ctx: &DrawCtx<'_>, rect: Rect, id: HitId, label: &str) {
        let bg = if self.pressed == Some(id) {
            PALETTE.secondary_pressed
        } else if self.hovered == Some(id) {
            PALETTE.secondary_hover
        } else {
            PALETTE.secondary_bg
        };
        ctx.fill_round_rect(rect, 7.0, bg);
        ctx.stroke_round_rect(rect, 7.0, 1.0, PALETTE.border);
        ctx.draw_text(label, rect, TextStyle::Button, PALETTE.text_1);
    }
}

fn rect_minimize() -> Rect {
    Rect::new(WIN_W - 80.0, 0.0, 40.0, TITLEBAR_H)
}

fn rect_close() -> Rect {
    Rect::new(WIN_W - 40.0, 0.0, 40.0, TITLEBAR_H)
}

fn rect_path_box() -> Rect {
    Rect::new(28.0, 142.0, 412.0, 34.0)
}

fn rect_browse_btn() -> Rect {
    Rect::new(448.0, 142.0, 84.0, 34.0)
}

fn rect_check(idx: usize) -> Rect {
    let col = (idx % 2) as f32;
    let row = (idx / 2) as f32;
    Rect::new(44.0 + col * 240.0, 232.0 + row * 40.0, 220.0, 30.0)
}

fn rect_launch_check() -> Rect {
    Rect::new(102.0, 204.0, 200.0, 32.0)
}

fn rect_delete_data_check() -> Rect {
    Rect::new(48.0, 208.0, 440.0, 32.0)
}

fn rect_footer_left() -> Rect {
    Rect::new(28.0, 354.0, 92.0, 38.0)
}

fn rect_footer_cancel() -> Rect {
    Rect::new(298.0, 354.0, 100.0, 38.0)
}

fn rect_footer_primary() -> Rect {
    Rect::new(412.0, 354.0, 120.0, 38.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_is_blocked_until_install_or_uninstall_completes() {
        let mut ui = SetupUi::new(false, Some(r"C:\Velt".into()));
        for screen in [
            Screen::InstallConfig,
            Screen::UninstallConfirm,
            Screen::InstallDone,
            Screen::UninstallDone,
        ] {
            ui.screen = screen;
            assert!(ui.can_close());
        }
        for screen in [Screen::InstallProgress, Screen::UninstallProgress] {
            ui.screen = screen;
            assert!(!ui.can_close());
            ui.shared_progress.lock().unwrap().error = Some("test failure".into());
            ui.finish_work();
            assert!(ui.can_close());
            assert!(ui.error_text.is_some());
        }
    }

    #[test]
    fn browse_click_requests_a_dialog_without_entering_a_modal_loop() {
        let ui = std::cell::RefCell::new(SetupUi::new(false, Some(r"C:\Velt".into())));
        let browse = ui.borrow_mut().on_click(HWND::default(), HitId::BrowseBtn);
        assert!(browse);
        let mut reentrant_paint = ui.try_borrow_mut().unwrap();
        assert_eq!(reentrant_paint.install_dir, r"C:\Velt");
        reentrant_paint.set_install_dir(r"D:\Velt");
        assert_eq!(reentrant_paint.install_dir, r"D:\Velt");
    }
}
