//! Native Windows system tray icon (Shell_NotifyIconW) and popup context menu.

use crate::config::IslandConfig;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, PostMessageW,
    SetForegroundWindow, TrackPopupMenuEx, HICON, HMENU, ICONINFO, MF_CHECKED, MF_DISABLED,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_NULL,
};

pub const WM_TRAY_ICON: u32 = 0x8000 + 101;
const TRAY_UID: u32 = 1;

// Context menu command IDs
pub const CMD_TOGGLE_HISTORY: u32 = 1001;
pub const CMD_OPEN_HOT: u32 = 1002;
pub const CMD_OPEN_HOT_RULE: u32 = 1003;
pub const CMD_OPEN_HOT_SERVER: u32 = 1004;
pub const CMD_OPEN_CFG_CLIENT: u32 = 1005;
pub const CMD_OPEN_CFG_SERVER: u32 = 1006;
pub const CMD_OPEN_CW_DIR: u32 = 1007;
pub const CMD_RESTART_ALL: u32 = 1010;
pub const CMD_RESTART_CLIENT: u32 = 1011;
pub const CMD_DEMO: u32 = 1012;
pub const CMD_POS_TOP_CENTER: u32 = 1020;
pub const CMD_POS_BOTTOM_RIGHT: u32 = 1021;
pub const CMD_THEME_DARK: u32 = 1030;
pub const CMD_THEME_LIGHT: u32 = 1031;
pub const CMD_DUR_3: u32 = 1040;
pub const CMD_DUR_5: u32 = 1041;
pub const CMD_DUR_8: u32 = 1042;
pub const CMD_DUR_0: u32 = 1043;
pub const CMD_TOGGLE_HIDE_IDLE: u32 = 1050;
pub const CMD_TOGGLE_AUDIO_METER: u32 = 1051;
pub const CMD_TOGGLE_AUTOSTART: u32 = 1052;
pub const CMD_SELECT_DIR: u32 = 1060;
pub const CMD_QUIT: u32 = 1099;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Recording,
    Transcribing,
    Warning,
}

pub struct TrayManager {
    hwnd: HWND,
    icon_idle: HICON,
    icon_recording: HICON,
    icon_transcribing: HICON,
    icon_warning: HICON,
    current_state: TrayState,
    status_text: String,
    added: bool,
}

impl TrayManager {
    pub fn new(hwnd: HWND) -> Self {
        let icon_idle = create_capsule_hicon((52, 211, 153));
        let icon_recording = create_capsule_hicon((255, 69, 58));
        let icon_transcribing = create_capsule_hicon((96, 165, 250));
        let icon_warning = create_capsule_hicon((251, 191, 36));

        let mut mgr = Self {
            hwnd,
            icon_idle,
            icon_recording,
            icon_transcribing,
            icon_warning,
            current_state: TrayState::Idle,
            status_text: "状态：初始化中...".to_string(),
            added: false,
        };
        mgr.add();
        mgr
    }

    pub fn add(&mut self) {
        let nid = self.build_nid();
        unsafe {
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn set_state(&mut self, state: TrayState) {
        if self.current_state == state {
            return;
        }
        self.current_state = state;
        self.modify();
    }

    pub fn set_status(&mut self, text: String) {
        self.status_text = text;
        self.modify();
    }

    fn modify(&self) {
        if !self.added {
            return;
        }
        let nid = self.build_nid();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove(&mut self) {
        if !self.added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.added = false;
    }

    fn current_icon(&self) -> HICON {
        match self.current_state {
            TrayState::Idle => self.icon_idle,
            TrayState::Recording => self.icon_recording,
            TrayState::Transcribing => self.icon_transcribing,
            TrayState::Warning => self.icon_warning,
        }
    }

    fn build_nid(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.current_icon(),
            ..Default::default()
        };
        let tip = format!("CapsWriter-Island\n{}", self.status_text);
        let wide: Vec<u16> = tip.encode_utf16().collect();
        let copy_len = wide.len().min(nid.szTip.len() - 1);
        nid.szTip[..copy_len].copy_from_slice(&wide[..copy_len]);
        nid
    }

    pub fn show_context_menu(
        &self,
        pt: POINT,
        config: &IslandConfig,
        autostart_enabled: bool,
        restart_busy: bool,
    ) -> u32 {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return 0;
            };

            let status_h = HSTRING::from(self.status_text.as_str());
            let _ = AppendMenuW(
                menu,
                MF_STRING | MF_DISABLED | MF_GRAYED,
                0,
                PCWSTR(status_h.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_HISTORY as usize, w!("展开 / 收起识别历史"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_HOT as usize, w!("编辑热词库 (hot.txt)"));
            if let Ok(dict_sub) = CreatePopupMenu() {
                let _ = AppendMenuW(dict_sub, MF_STRING, CMD_OPEN_HOT as usize, w!("客户端热词 (hot.txt，支持 ~~~ 黑名单)"));
                let _ = AppendMenuW(dict_sub, MF_STRING, CMD_OPEN_HOT_RULE as usize, w!("正则替换规则 (hot-rule.txt)"));
                let _ = AppendMenuW(dict_sub, MF_STRING, CMD_OPEN_HOT_SERVER as usize, w!("服务端热词 (hot-server.txt)"));
                let _ = AppendMenuW(dict_sub, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(dict_sub, MF_STRING, CMD_OPEN_CFG_CLIENT as usize, w!("客户端配置 (config_client.py)"));
                let _ = AppendMenuW(dict_sub, MF_STRING, CMD_OPEN_CFG_SERVER as usize, w!("服务端配置 (config_server.py)"));
                let _ = AppendMenuW(dict_sub, MF_STRING, CMD_OPEN_CW_DIR as usize, w!("打开 CapsWriter-Offline 目录"));
                let _ = AppendMenuW(menu, MF_POPUP, dict_sub.0 as usize, w!("词库与配置"));
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let restart_flags = if restart_busy {
                MF_STRING | MF_DISABLED | MF_GRAYED
            } else {
                MF_STRING
            };
            let _ = AppendMenuW(
                menu,
                restart_flags,
                CMD_RESTART_ALL as usize,
                w!("重启 CapsWriter-Offline（服务端 + 客户端）"),
            );
            let _ = AppendMenuW(
                menu,
                restart_flags,
                CMD_RESTART_CLIENT as usize,
                w!("仅重启 CapsWriter 客户端（快速修复录音）"),
            );

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_DEMO as usize, w!("演示灵动岛动画 (Demo)"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            // Position submenu
            if let Ok(pos_sub) = CreatePopupMenu() {
                append_check(
                    pos_sub,
                    CMD_POS_TOP_CENTER,
                    w!("顶部居中（灵动岛）"),
                    config.position_mode == "top_center",
                );
                append_check(
                    pos_sub,
                    CMD_POS_BOTTOM_RIGHT,
                    w!("右下角悬浮"),
                    config.position_mode == "bottom_right",
                );
                let _ = AppendMenuW(menu, MF_POPUP, pos_sub.0 as usize, w!("悬浮位置"));
            }

            // Theme submenu
            if let Ok(theme_sub) = CreatePopupMenu() {
                append_check(
                    theme_sub,
                    CMD_THEME_DARK,
                    w!("暗黑磨砂 (Dark)"),
                    config.theme != "light",
                );
                append_check(
                    theme_sub,
                    CMD_THEME_LIGHT,
                    w!("浅色玻璃 (Light)"),
                    config.theme == "light",
                );
                let _ = AppendMenuW(menu, MF_POPUP, theme_sub.0 as usize, w!("外观主题"));
            }

            // Result duration submenu
            if let Ok(dur_sub) = CreatePopupMenu() {
                append_check(
                    dur_sub,
                    CMD_DUR_3,
                    w!("3 秒"),
                    (config.result_duration_sec - 3.0).abs() < 0.1,
                );
                append_check(
                    dur_sub,
                    CMD_DUR_5,
                    w!("5 秒（默认）"),
                    (config.result_duration_sec - 5.0).abs() < 0.1,
                );
                append_check(
                    dur_sub,
                    CMD_DUR_8,
                    w!("8 秒"),
                    (config.result_duration_sec - 8.0).abs() < 0.1,
                );
                append_check(
                    dur_sub,
                    CMD_DUR_0,
                    w!("常驻直到手动关闭"),
                    config.result_duration_sec <= 0.05,
                );
                let _ = AppendMenuW(menu, MF_POPUP, dur_sub.0 as usize, w!("结果气泡保留时长"));
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            append_check(
                menu,
                CMD_TOGGLE_HIDE_IDLE,
                w!("待机时自动隐藏（录音才弹出）"),
                config.hide_when_idle,
            );
            append_check(
                menu,
                CMD_TOGGLE_AUDIO_METER,
                w!("实时麦克风声波"),
                config.enable_audio_meter,
            );
            append_check(
                menu,
                CMD_TOGGLE_AUTOSTART,
                w!("开机自动启动"),
                autostart_enabled,
            );

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_SELECT_DIR as usize,
                w!("选择 CapsWriter-Offline 目录..."),
            );
            let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, w!("退出 CapsWriter-Island"));

            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenuEx(
                menu,
                (TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            cmd.0 as u32
        }
    }
}

impl Drop for TrayManager {
    fn drop(&mut self) {
        self.remove();
        unsafe {
            for icon in [
                self.icon_idle,
                self.icon_recording,
                self.icon_transcribing,
                self.icon_warning,
            ] {
                if !icon.is_invalid() {
                    let _ = DestroyIcon(icon);
                }
            }
        }
    }
}

unsafe fn append_check(menu: HMENU, id: u32, label: PCWSTR, checked: bool) {
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, flags, id as usize, label);
}

/// Draw a crisp 32x32 ARGB capsule tray icon purely in memory (zero external deps).
fn create_capsule_hicon(dot_rgb: (u8, u8, u8)) -> HICON {
    const SIZE: i32 = 32;
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            // Capsule pill centered vertically: x in [2..30], y in [8..24], radius = 8
            let d_pill = sdf_rounded_box(fx - 16.0, fy - 16.0, 14.0, 8.0, 8.0);
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let mut a = 0.0f32;

            if d_pill < 1.0 {
                let cov = (0.5 - d_pill).clamp(0.0, 1.0);
                // Dark obsidian fill + subtle light rim
                let rim = if d_pill > -1.2 { 0.25 } else { 0.0 };
                r = 18.0 + rim * 235.0;
                g = 20.0 + rim * 235.0;
                b = 27.0 + rim * 235.0;
                a = cov;
            }

            // Status dot at (10.5, 16.0), radius 4.2
            let d_dot = ((fx - 10.5).hypot(fy - 16.0)) - 4.2;
            if d_dot < 0.8 {
                let cov = (0.5 - d_dot).clamp(0.0, 1.0);
                r = r * (1.0 - cov) + dot_rgb.0 as f32 * cov;
                g = g * (1.0 - cov) + dot_rgb.1 as f32 * cov;
                b = b * (1.0 - cov) + dot_rgb.2 as f32 * cov;
                a = a.max(cov);
            }

            // 3 crisp mini waveform bars on right: x = 18.5, 22.0, 25.5
            for (bx, half_h) in [(18.5f32, 3.0f32), (22.0, 5.0), (25.5, 3.4)] {
                let d_bar = sdf_rounded_box(fx - bx, fy - 16.0, 1.15, half_h, 1.0);
                if d_bar < 0.8 {
                    let cov = (0.5 - d_bar).clamp(0.0, 1.0);
                    r = r * (1.0 - cov) + 242.0 * cov;
                    g = g * (1.0 - cov) + 245.0 * cov;
                    b = b * (1.0 - cov) + 252.0 * cov;
                    a = a.max(cov);
                }
            }

            let idx = ((y * SIZE + x) * 4) as usize;
            pixels[idx] = b.clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = g.clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = r.clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = (a * 255.0).clamp(0.0, 255.0) as u8;
        }
    }

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(color_bmp) = CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            return HICON::default();
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        }
        let mask_bmp = CreateBitmap(SIZE, SIZE, 1, 1, None);
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&icon_info).unwrap_or_default();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        hicon
    }
}

fn sdf_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - (bx - r);
    let qy = py.abs() - (by - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}
