//! Modern Direct2D/DirectWrite rounded glassmorphic context menu with hover submenus.

use crate::config::IslandConfig;
use crate::theme::{rgba, with_alpha, IslandTheme};
use crate::tray::*;
use std::path::Path;
use windows::core::{w, Result};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW,
    MonitorFromPoint, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, KillTimer, LoadCursorW, RegisterClassExW, SetCursor, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage, UpdateLayeredWindow, GWLP_USERDATA,
    HCURSOR, HTCLIENT, IDC_ARROW, IDC_HAND, MA_NOACTIVATE, MSG, SW_SHOW, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WA_INACTIVE, WM_ACTIVATE, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const VK_LEFT: usize = 0x25;
const VK_UP: usize = 0x26;
const VK_RIGHT: usize = 0x27;
const VK_DOWN: usize = 0x28;
const TIMER_SUBMENU_GRACE: usize = 1;
const SUBMENU_GRACE_MS: u32 = 200;

const SHADOW_PAD: f32 = 12.0;
const MENU_RADIUS: f32 = 12.0;
const ITEM_H: f32 = 30.0;
const HEADER_H: f32 = 28.0;
const SEP_H: f32 = 11.0;
const PAD_V: f32 = 7.0;
const PAD_H: f32 = 6.0;
const SUBMENU_GAP: f32 = 4.0;

#[derive(Clone)]
pub enum MenuItemKind {
    Header { text: String, connected: bool },
    Separator,
    Action {
        id: u32,
        label: String,
        checked: bool,
        enabled: bool,
        danger: bool,
    },
    Submenu {
        label: String,
        children: Vec<MenuItemKind>,
    },
}

pub fn build_island_menu_items(
    status_text: &str,
    status_ready: bool,
    cw_running: bool,
    config: &IslandConfig,
    autostart_enabled: bool,
    restart_busy: bool,
) -> Vec<MenuItemKind> {
    let standalone = config.is_standalone();
    let restart_en = !restart_busy;
    let hk_low = config.hotkey.trim().to_ascii_lowercase();

    let mut items = vec![
        MenuItemKind::Header {
            text: status_text.to_string(),
            connected: status_ready,
        },
        MenuItemKind::Separator,
    ];

    if standalone {
        items.push(MenuItemKind::Action {
            id: CMD_TOGGLE_MODELS,
            label: "模型管理（下载 / 切换 / 删除）".into(),
            checked: false,
            enabled: true,
            danger: false,
        });
    }

    items.push(MenuItemKind::Action {
        id: CMD_TOGGLE_HISTORY,
        label: "展开 / 收起识别历史".into(),
        checked: false,
        enabled: true,
        danger: false,
    });
    items.push(MenuItemKind::Separator);
    items.push(MenuItemKind::Action {
        id: CMD_OPEN_HOT,
        label: "编辑热词库 (hot.txt)".into(),
        checked: false,
        enabled: true,
        danger: false,
    });

    if standalone {
        items.push(MenuItemKind::Submenu {
            label: "词库与文件".into(),
            children: vec![
                MenuItemKind::Action {
                    id: CMD_OPEN_HOT,
                    label: "音素热词 (hot.txt)".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_OPEN_HOT_RULE,
                    label: "正则规则 (hot-rule.txt)".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Separator,
                MenuItemKind::Action {
                    id: CMD_OPEN_MODELS_DIR,
                    label: "打开本地模型目录".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_OPEN_APP_DIR,
                    label: "打开程序所在目录".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
            ],
        });
        items.push(MenuItemKind::Submenu {
            label: "录音快捷键".into(),
            children: vec![
                MenuItemKind::Action {
                    id: CMD_HK_CAPS_HOLD,
                    label: "CapsLock（长按说话）".into(),
                    checked: (hk_low == "caps_lock" || hk_low == "capslock") && config.hold_mode,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_HK_CAPS_TOGGLE,
                    label: "CapsLock（单击切换）".into(),
                    checked: (hk_low == "caps_lock" || hk_low == "capslock") && !config.hold_mode,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_HK_RALT_TOGGLE,
                    label: "右 Alt（单击切换）".into(),
                    checked: (hk_low == "ralt" || hk_low == "alt_gr" || hk_low == "right_alt")
                        && !config.hold_mode,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_HK_X2_HOLD,
                    label: "鼠标侧键 X2（长按说话）".into(),
                    checked: hk_low == "x2" && config.hold_mode,
                    enabled: true,
                    danger: false,
                },
            ],
        });
    } else {
        items.push(MenuItemKind::Submenu {
            label: "词库与配置".into(),
            children: vec![
                MenuItemKind::Action {
                    id: CMD_OPEN_HOT,
                    label: "客户端热词 (hot.txt)".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_OPEN_HOT_RULE,
                    label: "正则替换规则 (hot-rule.txt)".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_OPEN_HOT_SERVER,
                    label: "服务端热词 (hot-server.txt)".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Separator,
                MenuItemKind::Action {
                    id: CMD_OPEN_CFG_CLIENT,
                    label: "客户端配置 (config_client.py)".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_OPEN_CFG_SERVER,
                    label: "服务端配置 (config_server.py)".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_OPEN_CW_DIR,
                    label: "打开 CapsWriter-Offline 目录".into(),
                    checked: false,
                    enabled: true,
                    danger: false,
                },
            ],
        });
        items.push(MenuItemKind::Separator);
        if cw_running {
            items.push(MenuItemKind::Action {
                id: CMD_RESTART_CLIENT,
                label: "仅重启 CapsWriter 客户端（快速）".into(),
                checked: false,
                enabled: restart_en,
                danger: false,
            });
            items.push(MenuItemKind::Action {
                id: CMD_RESTART_ALL,
                label: "重启 CapsWriter 全部服务".into(),
                checked: false,
                enabled: restart_en,
                danger: false,
            });
        } else {
            items.push(MenuItemKind::Action {
                id: CMD_RESTART_ALL,
                label: "启动 CapsWriter-Offline".into(),
                checked: false,
                enabled: restart_en,
                danger: false,
            });
        }
    }

    let mut prefs_children = vec![
        MenuItemKind::Action {
            id: CMD_TOGGLE_HIDE_IDLE,
            label: "待机时自动隐藏".into(),
            checked: config.hide_when_idle,
            enabled: true,
            danger: false,
        },
        MenuItemKind::Action {
            id: CMD_TOGGLE_FULLSCREEN_HIDE,
            label: "全屏时自动避让".into(),
            checked: config.auto_hide_fullscreen,
            enabled: true,
            danger: false,
        },
        MenuItemKind::Action {
            id: CMD_TOGGLE_FOLLOW_MONITOR,
            label: "跟随活动屏幕（多屏）".into(),
            checked: config.follow_active_monitor,
            enabled: true,
            danger: false,
        },
        MenuItemKind::Separator,
        MenuItemKind::Action {
            id: CMD_TOGGLE_AUDIO_METER,
            label: "实时麦克风声波".into(),
            checked: config.enable_audio_meter,
            enabled: true,
            danger: false,
        },
        MenuItemKind::Action {
            id: CMD_TOGGLE_SOUND_CUE,
            label: "录音提示音".into(),
            checked: config.enable_sound_cue,
            enabled: true,
            danger: false,
        },
        MenuItemKind::Action {
            id: CMD_TOGGLE_PERSIST_HISTORY,
            label: "保存识别历史到本地".into(),
            checked: config.persist_history,
            enabled: true,
            danger: false,
        },
    ];

    if standalone {
        prefs_children.push(MenuItemKind::Separator);
        prefs_children.push(MenuItemKind::Action {
            id: CMD_TOGGLE_USE_GPU,
            label: "GPU 硬件加速 (DML / Vulkan)".into(),
            checked: config.use_gpu,
            enabled: true,
            danger: false,
        });
        prefs_children.push(MenuItemKind::Action {
            id: CMD_TOGGLE_ITN,
            label: "中文数字自动转换 (ITN)".into(),
            checked: config.enable_itn,
            enabled: true,
            danger: false,
        });
        prefs_children.push(MenuItemKind::Action {
            id: CMD_TOGGLE_PASTE_MODE,
            label: "使用剪贴板粘贴上屏".into(),
            checked: config.paste_mode,
            enabled: true,
            danger: false,
        });
    } else {
        prefs_children.push(MenuItemKind::Separator);
        prefs_children.push(MenuItemKind::Action {
            id: CMD_TOGGLE_AUTO_LAUNCH_CW,
            label: "随本工具自动启动 CapsWriter".into(),
            checked: config.auto_launch_capswriter,
            enabled: true,
            danger: false,
        });
    }

    prefs_children.push(MenuItemKind::Separator);
    prefs_children.push(MenuItemKind::Action {
        id: CMD_TOGGLE_AUTOSTART,
        label: "开机自动启动".into(),
        checked: autostart_enabled,
        enabled: true,
        danger: false,
    });

    items.extend([
        MenuItemKind::Separator,
        MenuItemKind::Action {
            id: CMD_DEMO,
            label: "演示灵动岛动画".into(),
            checked: false,
            enabled: true,
            danger: false,
        },
        MenuItemKind::Submenu {
            label: "悬浮位置".into(),
            children: vec![
                MenuItemKind::Action {
                    id: CMD_POS_TOP_CENTER,
                    label: "顶部居中（灵动岛）".into(),
                    checked: config.position_mode == "top_center",
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_POS_BOTTOM_RIGHT,
                    label: "右下角悬浮".into(),
                    checked: config.position_mode == "bottom_right",
                    enabled: true,
                    danger: false,
                },
            ],
        },
        MenuItemKind::Submenu {
            label: "外观主题".into(),
            children: vec![
                MenuItemKind::Action {
                    id: CMD_THEME_DARK,
                    label: "暗黑磨砂 (Dark)".into(),
                    checked: config.theme != "light",
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_THEME_LIGHT,
                    label: "浅色玻璃 (Light)".into(),
                    checked: config.theme == "light",
                    enabled: true,
                    danger: false,
                },
            ],
        },
        MenuItemKind::Submenu {
            label: "结果气泡保留时长".into(),
            children: vec![
                MenuItemKind::Action {
                    id: CMD_DUR_3,
                    label: "3 秒".into(),
                    checked: (config.result_duration_sec - 3.0).abs() < 0.1,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_DUR_5,
                    label: "5 秒（默认）".into(),
                    checked: (config.result_duration_sec - 5.0).abs() < 0.1,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_DUR_8,
                    label: "8 秒".into(),
                    checked: (config.result_duration_sec - 8.0).abs() < 0.1,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_DUR_0,
                    label: "常驻直到手动关闭".into(),
                    checked: config.result_duration_sec <= 0.05,
                    enabled: true,
                    danger: false,
                },
            ],
        },
        MenuItemKind::Submenu {
            label: "偏好设置".into(),
            children: prefs_children,
        },
        MenuItemKind::Submenu {
            label: "运行模式".into(),
            children: vec![
                MenuItemKind::Action {
                    id: CMD_MODE_STANDALONE,
                    label: "独立一体化模式（内置 Rust 引擎）".into(),
                    checked: standalone,
                    enabled: true,
                    danger: false,
                },
                MenuItemKind::Action {
                    id: CMD_MODE_COMPANION,
                    label: "CapsWriter-Offline 伴侣模式".into(),
                    checked: !standalone,
                    enabled: true,
                    danger: false,
                },
            ],
        },
        MenuItemKind::Separator,
    ]);

    if !standalone {
        items.push(MenuItemKind::Action {
            id: CMD_SELECT_DIR,
            label: "选择 CapsWriter 目录...".into(),
            checked: false,
            enabled: true,
            danger: false,
        });
    }

    items.push(MenuItemKind::Action {
        id: CMD_QUIT,
        label: "退出 CapsWriter-Island".into(),
        checked: false,
        enabled: true,
        danger: true,
    });

    items
}

struct MenuGfx {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    stroke_round: ID2D1StrokeStyle,
    fmt_item: IDWriteTextFormat,
    fmt_header: IDWriteTextFormat,
}

impl MenuGfx {
    fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let stroke_round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )?;
            let fmt_item = make_fmt(&dwrite, 12.2, DWRITE_FONT_WEIGHT_REGULAR)?;
            let fmt_header = make_fmt(&dwrite, 10.6, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            Ok(Self {
                d2d,
                dwrite,
                stroke_round,
                fmt_item,
                fmt_header,
            })
        }
    }

    fn measure_text(&self, text: &str, header: bool) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let fmt = if header { &self.fmt_header } else { &self.fmt_item };
        unsafe {
            if let Ok(layout) = self.dwrite.CreateTextLayout(&wide, fmt, 600.0, 40.0) {
                let mut m = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut m).is_ok() {
                    return m.widthIncludingTrailingWhitespace;
                }
            }
        }
        text.chars().count() as f32 * 10.0
    }

    fn measure_panel(&self, items: &[MenuItemKind]) -> (f32, f32, Vec<(f32, f32)>) {
        let mut max_w = 196.0f32;
        let mut y = SHADOW_PAD + PAD_V;
        let mut row_ys = Vec::with_capacity(items.len());

        for item in items {
            match item {
                MenuItemKind::Header { text, .. } => {
                    max_w = max_w.max(self.measure_text(text, true) + 46.0);
                    row_ys.push((y, HEADER_H));
                    y += HEADER_H;
                }
                MenuItemKind::Separator => {
                    row_ys.push((y, SEP_H));
                    y += SEP_H;
                }
                MenuItemKind::Action { label, .. } => {
                    max_w = max_w.max(self.measure_text(label, false) + 58.0);
                    row_ys.push((y, ITEM_H));
                    y += ITEM_H;
                }
                MenuItemKind::Submenu { label, .. } => {
                    max_w = max_w.max(self.measure_text(label, false) + 66.0);
                    row_ys.push((y, ITEM_H));
                    y += ITEM_H;
                }
            }
        }

        let panel_w = max_w.clamp(196.0, 310.0);
        let panel_h = (y - SHADOW_PAD) + PAD_V;
        (panel_w, panel_h, row_ys)
    }
}

struct MenuSurface {
    rt: ID2D1DCRenderTarget,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    phys_w: i32,
    phys_h: i32,
}

impl MenuSurface {
    fn new(gfx: &MenuGfx, dip_w: f32, dip_h: f32, dpi: f32) -> Result<Self> {
        let scale = dpi / 96.0;
        let phys_w = (dip_w * scale).round().max(1.0) as i32;
        let phys_h = (dip_h * scale).round().max(1.0) as i32;
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = gfx.d2d.CreateDCRenderTarget(&props)?;
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let mem_dc = CreateCompatibleDC(HDC::default());
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: phys_w,
                    biHeight: -phys_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old_obj = SelectObject(mem_dc, bitmap);

            Ok(Self {
                rt,
                mem_dc,
                bitmap,
                old_obj,
                bits: bits as *mut u8,
                phys_w,
                phys_h,
            })
        }
    }

    fn draw_panel(
        &self,
        gfx: &MenuGfx,
        theme: IslandTheme,
        items: &[MenuItemKind],
        row_ys: &[(f32, f32)],
        panel_w: f32,
        panel_h: f32,
        hovered: Option<usize>,
        active_sub: Option<usize>,
    ) {
        unsafe {
            if !self.bits.is_null() {
                std::ptr::write_bytes(self.bits, 0, (self.phys_w * self.phys_h * 4) as usize);
            }
            let bind_rc = RECT {
                left: 0,
                top: 0,
                right: self.phys_w,
                bottom: self.phys_h,
            };
            if self.rt.BindDC(self.mem_dc, &bind_rc).is_err() {
                return;
            }

            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let px = SHADOW_PAD;
            let py = SHADOW_PAD;

            // Soft 7-step Gaussian drop shadow
            for i in (1..=7).rev() {
                let t = i as f32 / 7.0;
                let sp = t * 9.5;
                let ys = t * 3.0;
                let c = with_alpha(theme.shadow, (1.0 - t).powf(1.8) * 0.24);
                if c.a <= 0.002 {
                    continue;
                }
                if let Ok(b) = self.rt.CreateSolidColorBrush(&c, None) {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: px - sp,
                            top: py - sp + ys,
                            right: px + panel_w + sp,
                            bottom: py + panel_h + sp + ys,
                        },
                        radiusX: MENU_RADIUS + sp * 0.6,
                        radiusY: MENU_RADIUS + sp * 0.6,
                    };
                    self.rt.FillRoundedRectangle(&rr, &b);
                }
            }

            // Glass panel fill + subtle hairline border
            let panel_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: px,
                    top: py,
                    right: px + panel_w,
                    bottom: py + panel_h,
                },
                radiusX: MENU_RADIUS,
                radiusY: MENU_RADIUS,
            };
            if let Ok(bg) = self.rt.CreateSolidColorBrush(&theme.card_bg, None) {
                self.rt.FillRoundedRectangle(&panel_rr, &bg);
            }
            if let Ok(bd) = self.rt.CreateSolidColorBrush(&theme.card_border, None) {
                self.rt.DrawRoundedRectangle(&panel_rr, &bd, 1.0, None);
            }

            for (idx, item) in items.iter().enumerate() {
                let (ry, rh) = row_ys[idx];
                match item {
                    MenuItemKind::Header { text, connected } => {
                        let dot_col = if *connected {
                            theme.accent_idle
                        } else {
                            theme.accent_warning
                        };
                        let dx = px + 18.0;
                        let dy = ry + rh * 0.5;
                        if let Ok(halo) = self
                            .rt
                            .CreateSolidColorBrush(&with_alpha(dot_col, 0.25), None)
                        {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { x: dx, y: dy },
                                    radiusX: 5.5,
                                    radiusY: 5.5,
                                },
                                &halo,
                            );
                        }
                        if let Ok(dot) = self.rt.CreateSolidColorBrush(&dot_col, None) {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { x: dx, y: dy },
                                    radiusX: 3.2,
                                    radiusY: 3.2,
                                },
                                &dot,
                            );
                        }
                        self.draw_text(
                            text,
                            &gfx.fmt_header,
                            D2D_RECT_F {
                                left: px + 30.0,
                                top: ry,
                                right: px + panel_w - 14.0,
                                bottom: ry + rh,
                            },
                            theme.text_muted,
                        );
                    }
                    MenuItemKind::Separator => {
                        let sy = ry + rh * 0.5;
                        if let Ok(div) = self.rt.CreateSolidColorBrush(&theme.divider, None) {
                            self.rt.DrawLine(
                                D2D_POINT_2F {
                                    x: px + 12.0,
                                    y: sy,
                                },
                                D2D_POINT_2F {
                                    x: px + panel_w - 12.0,
                                    y: sy,
                                },
                                &div,
                                1.0,
                                None,
                            );
                        }
                    }
                    MenuItemKind::Action {
                        label,
                        checked,
                        enabled,
                        danger,
                        ..
                    } => {
                        let is_hl = hovered == Some(idx) && *enabled;
                        if is_hl {
                            let hl_col = if *danger {
                                rgba(239, 68, 68, 42)
                            } else {
                                theme.hover_row_bg
                            };
                            if let Ok(b) = self.rt.CreateSolidColorBrush(&hl_col, None) {
                                self.rt.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT {
                                        rect: D2D_RECT_F {
                                            left: px + PAD_H,
                                            top: ry + 1.0,
                                            right: px + panel_w - PAD_H,
                                            bottom: ry + rh - 1.0,
                                        },
                                        radiusX: 7.0,
                                        radiusY: 7.0,
                                    },
                                    &b,
                                );
                            }
                        }

                        if *checked {
                            self.draw_check(
                                gfx,
                                px + 19.0,
                                ry + rh * 0.5,
                                theme.accent_success,
                            );
                        }

                        let text_col = if !*enabled {
                            theme.text_muted
                        } else if *danger && is_hl {
                            theme.accent_recording
                        } else if *danger {
                            with_alpha(theme.accent_recording, 0.88)
                        } else {
                            theme.text_primary
                        };

                        self.draw_text(
                            label,
                            &gfx.fmt_item,
                            D2D_RECT_F {
                                left: px + 32.0,
                                top: ry,
                                right: px + panel_w - 14.0,
                                bottom: ry + rh,
                            },
                            text_col,
                        );
                    }
                    MenuItemKind::Submenu { label, .. } => {
                        let is_hl = hovered == Some(idx) || active_sub == Some(idx);
                        if is_hl {
                            if let Ok(b) = self.rt.CreateSolidColorBrush(&theme.hover_row_bg, None)
                            {
                                self.rt.FillRoundedRectangle(
                                    &D2D1_ROUNDED_RECT {
                                        rect: D2D_RECT_F {
                                            left: px + PAD_H,
                                            top: ry + 1.0,
                                            right: px + panel_w - PAD_H,
                                            bottom: ry + rh - 1.0,
                                        },
                                        radiusX: 7.0,
                                        radiusY: 7.0,
                                    },
                                    &b,
                                );
                            }
                        }

                        self.draw_text(
                            label,
                            &gfx.fmt_item,
                            D2D_RECT_F {
                                left: px + 32.0,
                                top: ry,
                                right: px + panel_w - 28.0,
                                bottom: ry + rh,
                            },
                            theme.text_primary,
                        );

                        self.draw_chevron(
                            gfx,
                            px + panel_w - 17.0,
                            ry + rh * 0.5,
                            if is_hl {
                                theme.text_primary
                            } else {
                                theme.text_muted
                            },
                        );
                    }
                }
            }

            let _ = self.rt.EndDraw(None, None);
        }
    }

    fn present(&self, hwnd: HWND, x: i32, y: i32) {
        unsafe {
            let pt_dst = POINT { x, y };
            let sz = SIZE {
                cx: self.phys_w,
                cy: self.phys_h,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                Some(&pt_dst),
                Some(&sz),
                self.mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    unsafe fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
    ) {
        let Ok(b) = self.rt.CreateSolidColorBrush(&color, None) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.rt.DrawText(
            &wide,
            fmt,
            &rect,
            &b,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    unsafe fn draw_check(&self, gfx: &MenuGfx, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        if let (Ok(geo), Ok(pen)) = (
            gfx.d2d.CreatePathGeometry(),
            self.rt.CreateSolidColorBrush(&color, None),
        ) {
            if let Ok(sink) = geo.Open() {
                sink.BeginFigure(
                    D2D_POINT_2F {
                        x: cx - 4.0,
                        y: cy + 0.3,
                    },
                    D2D1_FIGURE_BEGIN_HOLLOW,
                );
                sink.AddLine(D2D_POINT_2F {
                    x: cx - 1.0,
                    y: cy + 3.2,
                });
                sink.AddLine(D2D_POINT_2F {
                    x: cx + 4.4,
                    y: cy - 3.0,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                let _ = sink.Close();
                self.rt.DrawGeometry(&geo, &pen, 1.85, &gfx.stroke_round);
            }
        }
    }

    unsafe fn draw_chevron(&self, gfx: &MenuGfx, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        if let (Ok(geo), Ok(pen)) = (
            gfx.d2d.CreatePathGeometry(),
            self.rt.CreateSolidColorBrush(&color, None),
        ) {
            if let Ok(sink) = geo.Open() {
                sink.BeginFigure(
                    D2D_POINT_2F {
                        x: cx - 2.2,
                        y: cy - 3.8,
                    },
                    D2D1_FIGURE_BEGIN_HOLLOW,
                );
                sink.AddLine(D2D_POINT_2F {
                    x: cx + 2.0,
                    y: cy,
                });
                sink.AddLine(D2D_POINT_2F {
                    x: cx - 2.2,
                    y: cy + 3.8,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                let _ = sink.Close();
                self.rt.DrawGeometry(&geo, &pen, 1.5, &gfx.stroke_round);
            }
        }
    }

    fn save_bmp(&self, path: &Path, bg_rgb: (u8, u8, u8)) {
        if self.bits.is_null() {
            return;
        }
        let w = self.phys_w as usize;
        let h = self.phys_h as usize;
        let row_bytes = w * 3;
        let pad = (4 - (row_bytes % 4)) % 4;
        let stride = row_bytes + pad;
        let pixel_bytes = stride * h;
        let file_size = 54 + pixel_bytes;

        let mut buf = Vec::with_capacity(file_size);
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&(file_size as u32).to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&54u32.to_le_bytes());
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&(w as i32).to_le_bytes());
        buf.extend_from_slice(&(h as i32).to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&24u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
        buf.extend_from_slice(&2835i32.to_le_bytes());
        buf.extend_from_slice(&2835i32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());

        unsafe {
            let src = std::slice::from_raw_parts(self.bits, w * h * 4);
            for y in (0..h).rev() {
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    let a = src[i + 3] as f32 / 255.0;
                    let inv = 1.0 - a;
                    let b = (src[i] as f32 + bg_rgb.2 as f32 * inv).clamp(0.0, 255.0) as u8;
                    let g = (src[i + 1] as f32 + bg_rgb.1 as f32 * inv).clamp(0.0, 255.0) as u8;
                    let r = (src[i + 2] as f32 + bg_rgb.0 as f32 * inv).clamp(0.0, 255.0) as u8;
                    buf.push(b);
                    buf.push(g);
                    buf.push(r);
                }
                for _ in 0..pad {
                    buf.push(0);
                }
            }
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, buf);
    }
}

impl Drop for MenuSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.bitmap.is_invalid() {
                    let _ = DeleteObject(self.bitmap);
                }
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

struct ActiveSubmenu {
    parent_idx: usize,
    hwnd: HWND,
    items: Vec<MenuItemKind>,
    row_ys: Vec<(f32, f32)>,
    panel_w: f32,
    panel_h: f32,
    surface: MenuSurface,
    win_x: i32,
    win_y: i32,
    hovered: Option<usize>,
    tracking_leave: bool,
}

struct PopupSession {
    gfx: MenuGfx,
    theme: IslandTheme,
    dpi: f32,
    work_area: RECT,

    main_hwnd: HWND,
    items: Vec<MenuItemKind>,
    row_ys: Vec<(f32, f32)>,
    panel_w: f32,
    panel_h: f32,
    main_surface: MenuSurface,
    main_x: i32,
    main_y: i32,
    main_hovered: Option<usize>,
    main_tracking_leave: bool,

    submenu: Option<ActiveSubmenu>,
    sub_focused: bool,
    pending_main_hover: Option<usize>,
    grace_timer_active: bool,
    selected_cmd: u32,
    done: bool,

    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

fn is_selectable(item: &MenuItemKind) -> bool {
    matches!(
        item,
        MenuItemKind::Action { enabled: true, .. } | MenuItemKind::Submenu { .. }
    )
}

fn step_selectable(items: &[MenuItemKind], current: Option<usize>, dir: isize) -> Option<usize> {
    let selectable: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| is_selectable(item))
        .map(|(i, _)| i)
        .collect();
    if selectable.is_empty() {
        return None;
    }
    match current.and_then(|cur| selectable.iter().position(|&i| i == cur)) {
        Some(pos) => {
            let len = selectable.len() as isize;
            let next = (pos as isize + dir).rem_euclid(len) as usize;
            Some(selectable[next])
        }
        None => {
            if dir >= 0 {
                selectable.first().copied()
            } else {
                selectable.last().copied()
            }
        }
    }
}

impl PopupSession {
    fn cancel_grace_timer(&mut self) {
        if self.grace_timer_active {
            self.grace_timer_active = false;
            self.pending_main_hover = None;
            unsafe {
                let _ = KillTimer(self.main_hwnd, TIMER_SUBMENU_GRACE);
            }
        }
    }

    fn schedule_grace_timer(&mut self, target: Option<usize>) {
        self.pending_main_hover = target;
        self.grace_timer_active = true;
        unsafe {
            SetTimer(self.main_hwnd, TIMER_SUBMENU_GRACE, SUBMENU_GRACE_MS, None);
        }
    }

    fn on_grace_timer(&mut self) {
        let target = self.pending_main_hover;
        self.cancel_grace_timer();
        self.apply_main_hover_transition(target);
    }

    fn apply_main_hover_transition(&mut self, hit: Option<usize>) {
        self.main_hovered = hit;
        self.sub_focused = false;
        match hit.and_then(|i| self.items.get(i)) {
            Some(MenuItemKind::Submenu { .. }) => {
                if let Some(i) = hit {
                    self.open_submenu(i);
                }
            }
            Some(MenuItemKind::Action { .. }) => {
                self.close_submenu();
            }
            _ => {}
        }
        self.render_main();
    }
    fn render_main(&self) {
        let active_sub = self.submenu.as_ref().map(|s| s.parent_idx);
        self.main_surface.draw_panel(
            &self.gfx,
            self.theme,
            &self.items,
            &self.row_ys,
            self.panel_w,
            self.panel_h,
            self.main_hovered,
            active_sub,
        );
        self.main_surface.present(self.main_hwnd, self.main_x, self.main_y);
    }

    fn render_sub(&self) {
        if let Some(ref sub) = self.submenu {
            sub.surface.draw_panel(
                &self.gfx,
                self.theme,
                &sub.items,
                &sub.row_ys,
                sub.panel_w,
                sub.panel_h,
                sub.hovered,
                None,
            );
            sub.surface.present(sub.hwnd, sub.win_x, sub.win_y);
        }
    }

    fn close_submenu(&mut self) {
        self.sub_focused = false;
        if let Some(sub) = self.submenu.take() {
            unsafe {
                SetWindowLongPtrW(sub.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(sub.hwnd);
            }
        }
    }

    fn open_submenu(&mut self, parent_idx: usize) {
        if self.submenu.as_ref().map(|s| s.parent_idx) == Some(parent_idx) {
            return;
        }
        self.close_submenu();

        let children = match self.items.get(parent_idx) {
            Some(MenuItemKind::Submenu { children, .. }) => children.clone(),
            _ => return,
        };

        let (sw, sh, srows) = self.gfx.measure_panel(&children);
        let dip_w = sw + SHADOW_PAD * 2.0;
        let dip_h = sh + SHADOW_PAD * 2.0;
        let Ok(surface) = MenuSurface::new(&self.gfx, dip_w, dip_h, self.dpi) else {
            return;
        };

        let scale = self.dpi / 96.0;
        let shadow_px = (SHADOW_PAD * scale).round() as i32;
        let gap_px = (SUBMENU_GAP * scale).round() as i32;
        let parent_w_px = (self.panel_w * scale).round() as i32;
        let sub_w_px = (sw * scale).round() as i32;
        let sub_h_px = (sh * scale).round() as i32;
        let row_y_px = (self.row_ys[parent_idx].0 * scale).round() as i32;

        // Place submenu to the right of main menu, flip left if near right screen edge
        let mut sx = self.main_x + shadow_px + parent_w_px + gap_px - shadow_px;
        if sx + shadow_px + sub_w_px > self.work_area.right - 4 {
            sx = self.main_x + shadow_px - gap_px - sub_w_px - shadow_px;
        }
        sx = sx.max(self.work_area.left - shadow_px + 4);

        let mut sy = self.main_y + row_y_px - shadow_px - (PAD_V * scale).round() as i32;
        if sy + shadow_px + sub_h_px > self.work_area.bottom - 4 {
            sy = self.work_area.bottom - 4 - shadow_px - sub_h_px;
        }
        sy = sy.max(self.work_area.top - shadow_px + 4);

        let Ok(hinstance) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        let Ok(sub_hwnd) = (unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("CapsWriterIslandMenuClass"),
                w!(""),
                WS_POPUP,
                sx,
                sy,
                surface.phys_w,
                surface.phys_h,
                self.main_hwnd,
                None,
                hinstance,
                None,
            )
        }) else {
            return;
        };

        let self_ptr = self as *mut PopupSession as isize;
        unsafe {
            SetWindowLongPtrW(sub_hwnd, GWLP_USERDATA, self_ptr);
        }

        self.submenu = Some(ActiveSubmenu {
            parent_idx,
            hwnd: sub_hwnd,
            items: children,
            row_ys: srows,
            panel_w: sw,
            panel_h: sh,
            surface,
            win_x: sx,
            win_y: sy,
            hovered: None,
            tracking_leave: false,
        });
        self.render_sub();
        unsafe {
            let _ = ShowWindow(sub_hwnd, SW_SHOWNOACTIVATE);
        }
        self.render_main();
    }

    fn hit_test(items: &[MenuItemKind], row_ys: &[(f32, f32)], panel_w: f32, x: f32, y: f32) -> Option<usize> {
        if x < SHADOW_PAD || x > SHADOW_PAD + panel_w {
            return None;
        }
        for (i, &(ry, rh)) in row_ys.iter().enumerate() {
            if y >= ry && y < ry + rh {
                return match &items[i] {
                    MenuItemKind::Action { enabled: true, .. } | MenuItemKind::Submenu { .. } => {
                        Some(i)
                    }
                    _ => None,
                };
            }
        }
        None
    }

    fn on_move(&mut self, hwnd: HWND, lparam: LPARAM) {
        let px = (lparam.0 & 0xFFFF) as i16 as f32;
        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        let scale = self.dpi / 96.0;
        let x = px / scale;
        let y = py / scale;

        if hwnd == self.main_hwnd {
            if !self.main_tracking_leave {
                self.main_tracking_leave = true;
                track_leave(hwnd);
            }
            let hit = Self::hit_test(&self.items, &self.row_ys, self.panel_w, x, y);
            if hit != self.main_hovered {
                if let Some(active_parent) = self.submenu.as_ref().map(|s| s.parent_idx) {
                    if hit == Some(active_parent) {
                        self.cancel_grace_timer();
                        self.main_hovered = hit;
                        self.sub_focused = false;
                        self.render_main();
                    } else if hit.is_some() {
                        // Keep open submenu alive during diagonal cursor transit for 200ms
                        self.main_hovered = hit;
                        self.sub_focused = false;
                        self.schedule_grace_timer(hit);
                        self.render_main();
                    } else {
                        self.main_hovered = None;
                        self.render_main();
                    }
                } else {
                    self.apply_main_hover_transition(hit);
                }
            }
        } else if let Some(ref mut sub) = self.submenu {
            if hwnd == sub.hwnd {
                let parent_idx = sub.parent_idx;
                if !sub.tracking_leave {
                    sub.tracking_leave = true;
                    track_leave(hwnd);
                }
                let hit = Self::hit_test(&sub.items, &sub.row_ys, sub.panel_w, x, y);
                let sub_changed = hit != sub.hovered;
                if sub_changed {
                    sub.hovered = hit;
                }
                let need_main_refresh =
                    self.grace_timer_active || self.main_hovered != Some(parent_idx);
                self.cancel_grace_timer();
                self.sub_focused = true;
                if self.main_hovered != Some(parent_idx) {
                    self.main_hovered = Some(parent_idx);
                }
                if need_main_refresh {
                    self.render_main();
                }
                if sub_changed {
                    self.render_sub();
                }
            }
        }
    }

    fn on_leave(&mut self, hwnd: HWND) {
        if hwnd == self.main_hwnd {
            self.main_tracking_leave = false;
            if self.main_hovered.is_some() {
                self.main_hovered = None;
                self.render_main();
            }
        } else if let Some(ref mut sub) = self.submenu {
            if hwnd == sub.hwnd {
                sub.tracking_leave = false;
                if sub.hovered.is_some() {
                    sub.hovered = None;
                    self.render_sub();
                }
            }
        }
    }

    fn on_click(&mut self, hwnd: HWND, lparam: LPARAM) {
        self.cancel_grace_timer();
        let px = (lparam.0 & 0xFFFF) as i16 as f32;
        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        let scale = self.dpi / 96.0;
        let x = px / scale;
        let y = py / scale;

        if hwnd == self.main_hwnd {
            if let Some(idx) = Self::hit_test(&self.items, &self.row_ys, self.panel_w, x, y) {
                match &self.items[idx] {
                    MenuItemKind::Action {
                        id, enabled: true, ..
                    } => {
                        self.selected_cmd = *id;
                        self.done = true;
                    }
                    MenuItemKind::Submenu { .. } => {
                        self.open_submenu(idx);
                    }
                    _ => {}
                }
            } else {
                self.done = true;
            }
        } else if let Some(ref sub) = self.submenu {
            if hwnd == sub.hwnd {
                if let Some(idx) = Self::hit_test(&sub.items, &sub.row_ys, sub.panel_w, x, y) {
                    if let MenuItemKind::Action {
                        id, enabled: true, ..
                    } = &sub.items[idx]
                    {
                        self.selected_cmd = *id;
                        self.done = true;
                    }
                } else {
                    self.done = true;
                }
            }
        }
    }

    fn on_keydown(&mut self, vk: usize) {
        self.cancel_grace_timer();
        match vk {
            VK_ESCAPE => {
                if self.submenu.is_some() {
                    let parent = self.submenu.as_ref().map(|s| s.parent_idx);
                    self.close_submenu();
                    if parent.is_some() {
                        self.main_hovered = parent;
                    }
                    self.render_main();
                } else {
                    self.done = true;
                }
            }
            VK_UP | VK_DOWN => {
                let dir = if vk == VK_UP { -1 } else { 1 };
                if self.sub_focused && self.submenu.is_some() {
                    if let Some(ref mut sub) = self.submenu {
                        sub.hovered = step_selectable(&sub.items, sub.hovered, dir);
                    }
                    self.render_sub();
                } else {
                    if self.submenu.is_some() {
                        self.close_submenu();
                    }
                    self.main_hovered = step_selectable(&self.items, self.main_hovered, dir);
                    self.render_main();
                }
            }
            VK_RIGHT => {
                if !self.sub_focused {
                    if let Some(idx) = self.main_hovered {
                        if matches!(self.items.get(idx), Some(MenuItemKind::Submenu { .. })) {
                            self.open_submenu(idx);
                            if let Some(ref mut sub) = self.submenu {
                                sub.hovered = step_selectable(&sub.items, None, 1);
                            }
                            self.sub_focused = true;
                            self.render_sub();
                        }
                    }
                }
            }
            VK_LEFT => {
                if let Some(parent) = self.submenu.as_ref().map(|s| s.parent_idx) {
                    self.close_submenu();
                    self.main_hovered = Some(parent);
                    self.render_main();
                }
            }
            VK_RETURN => {
                if self.sub_focused {
                    if let Some(ref sub) = self.submenu {
                        if let Some(idx) = sub.hovered {
                            if let Some(MenuItemKind::Action {
                                id, enabled: true, ..
                            }) = sub.items.get(idx)
                            {
                                self.selected_cmd = *id;
                                self.done = true;
                            }
                        }
                    }
                } else if let Some(idx) = self.main_hovered {
                    match self.items.get(idx) {
                        Some(MenuItemKind::Action {
                            id, enabled: true, ..
                        }) => {
                            self.selected_cmd = *id;
                            self.done = true;
                        }
                        Some(MenuItemKind::Submenu { .. }) => {
                            self.open_submenu(idx);
                            if let Some(ref mut sub) = self.submenu {
                                sub.hovered = step_selectable(&sub.items, None, 1);
                            }
                            self.sub_focused = true;
                            self.render_sub();
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Show the modern Direct2D glassmorphic popup menu synchronously and return chosen command ID (or 0).
pub fn show_modern_context_menu(
    owner: HWND,
    anchor: POINT,
    theme: IslandTheme,
    items: Vec<MenuItemKind>,
) -> u32 {
    let Ok(gfx) = MenuGfx::new() else {
        return 0;
    };

    let hinstance = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => return 0,
    };

    let class_name = w!("CapsWriterIslandMenuClass");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(menu_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let work_area = monitor_work_area_at(anchor);
    let dpi = unsafe { GetDpiForWindow(owner).max(96) as f32 };
    let scale = dpi / 96.0;

    let (panel_w, panel_h, row_ys) = gfx.measure_panel(&items);
    let dip_w = panel_w + SHADOW_PAD * 2.0;
    let dip_h = panel_h + SHADOW_PAD * 2.0;
    let Ok(main_surface) = MenuSurface::new(&gfx, dip_w, dip_h, dpi) else {
        return 0;
    };

    let shadow_px = (SHADOW_PAD * scale).round() as i32;
    let panel_w_px = (panel_w * scale).round() as i32;
    let panel_h_px = (panel_h * scale).round() as i32;

    // Position cleanly inside monitor work area (flips left/up automatically near tray or edges)
    let mut mx = anchor.x - shadow_px;
    if mx + shadow_px + panel_w_px > work_area.right - 6 {
        mx = anchor.x - panel_w_px - shadow_px;
    }
    mx = mx
        .max(work_area.left - shadow_px + 6)
        .min(work_area.right - shadow_px - panel_w_px - 6);

    let mut my = anchor.y - shadow_px;
    if my + shadow_px + panel_h_px > work_area.bottom - 6 {
        my = anchor.y - panel_h_px - shadow_px;
    }
    my = my
        .max(work_area.top - shadow_px + 6)
        .min(work_area.bottom - shadow_px - panel_h_px - 6);

    let Ok(main_hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!(""),
            WS_POPUP,
            mx,
            my,
            main_surface.phys_w,
            main_surface.phys_h,
            owner,
            None,
            hinstance,
            None,
        )
    }) else {
        return 0;
    };

    let session = Box::new(PopupSession {
        gfx,
        theme,
        dpi,
        work_area,
        main_hwnd,
        items,
        row_ys,
        panel_w,
        panel_h,
        main_surface,
        main_x: mx,
        main_y: my,
        main_hovered: None,
        main_tracking_leave: false,
        submenu: None,
        sub_focused: false,
        pending_main_hover: None,
        grace_timer_active: false,
        selected_cmd: 0,
        done: false,
        cursor_arrow: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        cursor_hand: unsafe { LoadCursorW(None, IDC_HAND).unwrap_or_default() },
    });

    let sess_ptr = Box::into_raw(session);
    unsafe {
        SetWindowLongPtrW(main_hwnd, GWLP_USERDATA, sess_ptr as isize);
        (*sess_ptr).render_main();
        let _ = ShowWindow(main_hwnd, SW_SHOW);
        let _ = SetForegroundWindow(main_hwnd);

        // Local modal loop while popup is open
        let mut msg = MSG::default();
        while !(*sess_ptr).done && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let result = (*sess_ptr).selected_cmd;
        (*sess_ptr).cancel_grace_timer();
        (*sess_ptr).close_submenu();
        SetWindowLongPtrW(main_hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(main_hwnd);
        drop(Box::from_raw(sess_ptr));
        result
    }
}

unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupSession;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let sess = &mut *ptr;

    match msg {
        WM_MOUSEACTIVATE => {
            if hwnd != sess.main_hwnd {
                LRESULT(MA_NOACTIVATE as isize)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_MOUSEMOVE => {
            sess.on_move(hwnd, lparam);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            sess.on_leave(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let over = if hwnd == sess.main_hwnd {
                    sess.main_hovered.is_some()
                } else {
                    sess.submenu.as_ref().map(|s| s.hovered.is_some()).unwrap_or(false)
                };
                SetCursor(if over { sess.cursor_hand } else { sess.cursor_arrow });
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            sess.on_click(hwnd, lparam);
            LRESULT(0)
        }
        WM_TIMER => {
            if hwnd == sess.main_hwnd && wparam.0 == TIMER_SUBMENU_GRACE {
                sess.on_grace_timer();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            sess.on_keydown(wparam.0);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let state = (wparam.0 & 0xFFFF) as u32;
            if state == WA_INACTIVE {
                let target = HWND(lparam.0 as *mut _);
                let is_our_sub = sess.submenu.as_ref().map(|s| s.hwnd == target).unwrap_or(false);
                if target != sess.main_hwnd && !is_our_sub {
                    sess.done = true;
                }
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            let target = HWND(wparam.0 as *mut _);
            let is_our_sub = sess.submenu.as_ref().map(|s| s.hwnd == target).unwrap_or(false);
            if target != sess.main_hwnd && !is_our_sub {
                sess.done = true;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn track_leave(hwnd: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut tme);
    }
}

fn monitor_work_area_at(pt: POINT) -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return mi.rcWork;
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    }
}

unsafe fn make_fmt(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat> {
    let fmt = dwrite.CreateTextFormat(
        w!("Microsoft YaHei UI"),
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("zh-CN"),
    )?;
    fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
    fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    Ok(fmt)
}

/// Offline Direct2D visual QC render for the modern menu (Dark, Submenu & Light).
pub fn render_menu_qc_snapshots(out_dir: &Path) -> Result<()> {
    let gfx = MenuGfx::new()?;
    let cfg = IslandConfig::default();
    let items = build_island_menu_items(
        "已就绪：Qwen3-ASR 1.7B (Q5_K)",
        true,
        true,
        &cfg,
        true,
        false,
    );
    let (pw, ph, rows) = gfx.measure_panel(&items);
    let surf = MenuSurface::new(&gfx, pw + SHADOW_PAD * 2.0, ph + SHADOW_PAD * 2.0, 144.0)?;

    // Highlight "偏好设置" submenu row
    let prefs_idx = items
        .iter()
        .position(|it| matches!(it, MenuItemKind::Submenu { label, .. } if label == "偏好设置"));
    surf.draw_panel(
        &gfx,
        crate::theme::DARK_THEME,
        &items,
        &rows,
        pw,
        ph,
        prefs_idx,
        prefs_idx,
    );
    surf.save_bmp(&out_dir.join("rust_menu_dark.bmp"), (248, 250, 252));

    // Also render the "偏好设置" submenu panel in Dark theme for showcase compositing
    if let Some(MenuItemKind::Submenu { children, .. }) =
        prefs_idx.and_then(|i| items.get(i))
    {
        let (sw, sh, srows) = gfx.measure_panel(children);
        let sub_surf =
            MenuSurface::new(&gfx, sw + SHADOW_PAD * 2.0, sh + SHADOW_PAD * 2.0, 144.0)?;
        sub_surf.draw_panel(
            &gfx,
            crate::theme::DARK_THEME,
            children,
            &srows,
            sw,
            sh,
            Some(1),
            None,
        );
        sub_surf.save_bmp(&out_dir.join("rust_menu_sub_dark.bmp"), (248, 250, 252));
    }

    surf.draw_panel(
        &gfx,
        crate::theme::LIGHT_THEME,
        &items,
        &rows,
        pw,
        ph,
        Some(4),
        None,
    );
    surf.save_bmp(&out_dir.join("rust_menu_light.bmp"), (19, 24, 35));
    Ok(())
}
