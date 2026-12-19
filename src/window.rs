//! Native Win32 focus-free layered Dynamic Island window, state machine, and interactions.

use crate::audio_capture::{AudioCapturer, BAR_COUNT};
use crate::config::IslandConfig;
use crate::controller::{open_path_in_shell, CapsWriterController};
use crate::discovery::{
    detect_client_settings, is_capswriter_running, resolve_client_log_path,
};
use crate::hotkey::{GlobalHotkey, HotkeyEvent};
use crate::hotword::{ensure_default_hot_files, HotwordEngine};
use crate::itn;
use crate::menu::{build_island_menu_items, show_modern_context_menu};
use crate::model_manager::{
    dir_size_bytes, find_spec, format_bytes, import_local_model, is_model_installed,
    mirror_display_name, model_dir_for, next_mirror, spawn_model_download, AsrWorker, ModelEvent,
    ModelRowState, MODEL_CATALOG,
};
use crate::monitor::{CapsWriterMonitor, MonitorEvent};
use crate::output;
use crate::renderer::{
    format_idle_label, format_result_pill_title, D2DRenderer, HistoryItem, HitRects, IslandState,
    ModelBtnAction, RenderSnapshot, CANVAS_H, CANVAS_W, MAX_VISIBLE_HISTORY, MODELS_CARD_W,
    MODEL_ROW_H, PILL_EDGE_PAD, RESULT_BODY_MAX_H,
};
use crate::sound;
use crate::theme::{get_theme, IslandTheme};
use crate::tray::*;
use std::collections::{HashMap, VecDeque};
use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW, GetCursorPos,
    GetDesktopWindow, GetForegroundWindow, GetMessageW, GetShellWindow, GetWindowLongPtrW,
    GetWindowRect, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TranslateMessage, CS_DBLCLKS, GWLP_USERDATA, HCURSOR, HTCLIENT, HWND_TOPMOST,
    IDC_ARROW, IDC_HAND, MA_NOACTIVATE, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_APP_EVENT: u32 = 0x8000 + 201;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DWMCOMPOSITIONCHANGED: u32 = 0x031E;

const TIMER_ANIM: usize = 1;
const TIMER_REDISCOVER: usize = 2;
const TIMER_DEMO_STEP1: usize = 3;
const TIMER_DEMO_STEP2: usize = 4;
const TIMER_ENV_CHECK: usize = 5;

const AUTOSTART_SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const AUTOSTART_VALUE: PCWSTR = w!("CapsWriterIsland");

#[derive(Debug)]
pub enum AppEvent {
    Monitor(MonitorEvent),
    Hotkey(HotkeyEvent),
    Model(ModelEvent),
    Ipc(String),
    RestartFinished(bool, String),
}

pub type EventQueue = Arc<Mutex<VecDeque<AppEvent>>>;

pub fn post_app_event(hwnd_raw: isize, queue: &EventQueue, evt: AppEvent) {
    if let Ok(mut q) = queue.lock() {
        q.push_back(evt);
    }
    unsafe {
        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_APP_EVENT, WPARAM(0), LPARAM(0));
    }
}

pub struct IslandApp {
    hwnd: HWND,
    config_path: PathBuf,
    history_path: PathBuf,
    hot_path: PathBuf,
    hot_rule_path: PathBuf,
    models_dir: PathBuf,
    runtime_dir: PathBuf,
    config: IslandConfig,
    theme: IslandTheme,
    renderer: D2DRenderer,
    tray: TrayManager,
    monitor: CapsWriterMonitor,
    controller: CapsWriterController,
    audio_capturer: AudioCapturer,
    hotkey_hook: GlobalHotkey,
    asr_worker: AsrWorker,
    hotwords: HotwordEngine,
    queue: EventQueue,
    taskbar_created_msg: u32,

    hotkey_label: String,
    state: IslandState,
    log_connected: bool,
    warning_text: String,
    busy_text: String,
    notice_text: String,
    result_text: String,
    result_latency: f32,
    result_refined: bool,
    result_scroll: f32,
    result_max_scroll: f32,
    history: Vec<HistoryItem>,
    history_open: bool,
    history_scroll: usize,
    models_open: bool,
    loaded_model_id: Option<String>,
    loading_model_id: Option<String>,
    downloads: HashMap<String, (f32, String, Arc<AtomicBool>)>,
    confirm_delete: Option<(String, Instant)>,
    model_rows_cache: Vec<ModelRowState>,
    model_total_disk_cache: String,
    demo_active: bool,

    rec_start_ts: Instant,
    result_remaining_sec: f32,
    temp_state_until: Option<Instant>,
    copied_until: Option<Instant>,
    copied_history_idx: Option<usize>,
    last_tick: Instant,
    anim_running: bool,

    cur_pill_w: f32,
    cur_pill_h: f32,
    cur_opacity: f32,
    cur_card_prog: f32,
    cur_card_w: f32,
    cur_card_h: f32,
    spin_angle: f32,
    pulse_phase: f32,
    bars: [f32; BAR_COUNT],

    win_x: i32,
    win_y: i32,
    current_monitor: HMONITOR,
    fullscreen_occluded: bool,
    needs_surface_recovery: bool,
    expand_upward: bool,
    hits: HitRects,

    hover_x: f32,
    hover_y: f32,
    hovering_surface: bool,
    tracking_leave: bool,
    dragging: bool,
    drag_moved: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,

    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

impl IslandApp {
    pub fn run(
        config_path: PathBuf,
        mut config: IslandConfig,
        initial_cw_dir: Option<PathBuf>,
        initial_log: Option<PathBuf>,
        hotkey_label: String,
        enable_udp_listener: bool,
        udp_listen_port: u16,
        udp_control_port: u16,
        start_demo: bool,
        ipc_hook: impl FnOnce(isize, EventQueue),
    ) -> windows::core::Result<()> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

        let hinstance = unsafe { GetModuleHandleW(None)? };
        let class_name = w!("CapsWriterIslandWindowClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&wc);
        }

        let ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                class_name,
                w!("CapsWriter-Island"),
                WS_POPUP,
                0,
                0,
                CANVAS_W as i32,
                CANVAS_H as i32,
                None,
                None,
                hinstance,
                None,
            )?
        };

        let dpi = unsafe { GetDpiForWindow(hwnd).max(96) as f32 };
        let renderer = D2DRenderer::new(dpi)?;
        let tray = TrayManager::new(hwnd);

        let queue: EventQueue = Arc::new(Mutex::new(VecDeque::new()));
        let hwnd_raw = hwnd.0 as isize;
        let mon_q = Arc::clone(&queue);
        let monitor = CapsWriterMonitor::start(
            initial_log,
            enable_udp_listener,
            udp_listen_port,
            config.udp_control_host.clone(),
            udp_control_port,
            move |evt| {
                post_app_event(hwnd_raw, &mon_q, AppEvent::Monitor(evt));
            },
        );

        let hk_q = Arc::clone(&queue);
        let hotkey_hook = GlobalHotkey::start(
            &config.hotkey,
            config.hold_mode,
            config.suppress_hotkey,
            config.is_standalone(),
            move |evt| {
                post_app_event(hwnd_raw, &hk_q, AppEvent::Hotkey(evt));
            },
        );

        let asr_q = Arc::clone(&queue);
        let asr_worker = AsrWorker::start(move |evt| {
            post_app_event(hwnd_raw, &asr_q, AppEvent::Model(evt));
        });

        ipc_hook(hwnd_raw, Arc::clone(&queue));

        if let Some(ref d) = initial_cw_dir {
            if config.capswriter_dir.is_empty() {
                config.capswriter_dir = d.to_string_lossy().to_string();
            }
        }
        if !config_path.exists() {
            config.save(&config_path);
        }

        let theme = get_theme(&config.theme);
        let expand_upward = config.position_mode == "bottom_right";
        let init_opacity = if config.hide_when_idle {
            0.0
        } else {
            config.idle_opacity.clamp(0.25, 1.0)
        };
        let audio_capturer = AudioCapturer::new(config.enable_audio_meter);
        let history_path = IslandConfig::history_path_for(&config_path);
        let hot_path = IslandConfig::hot_path_for(&config_path);
        let hot_rule_path = IslandConfig::hot_rule_path_for(&config_path);
        let models_dir = IslandConfig::models_dir_for(&config_path);
        let runtime_dir = IslandConfig::runtime_dir_for(&config_path);

        let mut hotwords = HotwordEngine::new(config.hotword_thresh);
        if config.is_standalone() {
            ensure_default_hot_files(&hot_path, &hot_rule_path);
            hotwords.bind_files(hot_path.clone(), hot_rule_path.clone());
        }

        let initial_history = if config.persist_history {
            load_history(&history_path, config.history_limit)
        } else {
            Vec::new()
        };

        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let cursor_arrow = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
        let cursor_hand = unsafe { LoadCursorW(None, IDC_HAND).unwrap_or_default() };

        let mut app = Box::new(Self {
            hwnd,
            config_path,
            history_path,
            hot_path,
            hot_rule_path,
            models_dir,
            runtime_dir,
            config,
            theme,
            renderer,
            tray,
            monitor,
            controller: CapsWriterController::new(),
            audio_capturer,
            hotkey_hook,
            asr_worker,
            hotwords,
            queue,
            taskbar_created_msg,
            hotkey_label,
            state: IslandState::Idle,
            log_connected: false,
            warning_text: String::new(),
            busy_text: String::new(),
            notice_text: String::new(),
            result_text: String::new(),
            result_latency: 0.0,
            result_refined: false,
            result_scroll: 0.0,
            result_max_scroll: 0.0,
            history: initial_history,
            history_open: false,
            history_scroll: 0,
            models_open: false,
            loaded_model_id: None,
            loading_model_id: None,
            downloads: HashMap::new(),
            confirm_delete: None,
            model_rows_cache: Vec::new(),
            model_total_disk_cache: "0 MB".to_string(),
            demo_active: false,
            rec_start_ts: Instant::now(),
            result_remaining_sec: 0.0,
            temp_state_until: None,
            copied_until: None,
            copied_history_idx: None,
            last_tick: Instant::now(),
            anim_running: false,
            cur_pill_w: 110.0,
            cur_pill_h: 28.0,
            cur_opacity: init_opacity,
            cur_card_prog: 0.0,
            cur_card_w: 320.0,
            cur_card_h: 100.0,
            spin_angle: 0.0,
            pulse_phase: 0.0,
            bars: [0.14; BAR_COUNT],
            win_x: 0,
            win_y: 0,
            current_monitor: primary_monitor_handle(),
            fullscreen_occluded: false,
            needs_surface_recovery: false,
            expand_upward,
            hits: HitRects::default(),
            hover_x: -1.0,
            hover_y: -1.0,
            hovering_surface: false,
            tracking_leave: false,
            dragging: false,
            drag_moved: false,
            drag_start_cursor: POINT::default(),
            drag_start_win: POINT::default(),
            cursor_arrow,
            cursor_hand,
        });

        let (tw, th) = app.target_pill_size();
        app.cur_pill_w = tw;
        app.cur_pill_h = th;
        app.apply_position_from_config();

        let app_ptr = Box::into_raw(app);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetTimer(hwnd, TIMER_REDISCOVER, 4000, None);
            SetTimer(hwnd, TIMER_ENV_CHECK, 450, None);
            (*app_ptr).refresh_models_cache();
            (*app_ptr).refresh_environment();
            (*app_ptr).present();
            if (*app_ptr).config.is_standalone() {
                if !start_demo {
                    (*app_ptr).auto_load_startup_model();
                }
            } else if (*app_ptr).config.auto_launch_capswriter
                && !is_capswriter_running()
                && (*app_ptr).current_cw_dir().is_some()
            {
                (*app_ptr).trigger_restart(true, true);
            }
            if start_demo {
                (*app_ptr).run_demo_sequence();
            }
            trim_working_set();

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            // Reclaim and drop cleanly
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let mut boxed = Box::from_raw(app_ptr);
            boxed.hotkey_hook.stop();
            boxed.audio_capturer.stop_discard();
            boxed.asr_worker.stop();
            boxed.monitor.stop();
            drop(boxed);
            CoUninitialize();
        }
        Ok(())
    }

    fn work_area_for(&self, hmon: HMONITOR) -> RECT {
        monitor_info_rect(hmon).0
    }

    fn active_work_area(&self) -> RECT {
        self.work_area_for(self.current_monitor)
    }

    fn apply_position_from_config(&mut self) {
        let target_mon = if self.config.follow_active_monitor && self.config.position_mode != "custom"
        {
            active_monitor_handle(self.hwnd)
        } else if self.config.position_mode == "custom" {
            if let (Some(cx), Some(top)) = (self.config.custom_x, self.config.custom_y) {
                unsafe { MonitorFromPoint(POINT { x: cx, y: top }, MONITOR_DEFAULTTONEAREST) }
            } else {
                primary_monitor_handle()
            }
        } else {
            primary_monitor_handle()
        };
        self.current_monitor = target_mon;
        let mon_dpi = monitor_dpi(target_mon);
        let _ = self.renderer.set_dpi(mon_dpi);

        let work = self.active_work_area();
        let scale = self.renderer.dpi_scale();
        let (phys_w, phys_h) = self.renderer.phys_size();
        let edge_px = (PILL_EDGE_PAD * scale).round() as i32;

        match self.config.position_mode.as_str() {
            "bottom_right" => {
                self.expand_upward = true;
                self.win_x = work.right - phys_w - (12.0 * scale).round() as i32;
                self.win_y = work.bottom - phys_h - (6.0 * scale).round() as i32;
            }
            "custom" => {
                if let (Some(cx), Some(top)) = (self.config.custom_x, self.config.custom_y) {
                    let pill_h_px = (self.cur_pill_h * scale).round() as i32;
                    let (clamped_cx, clamped_top) = clamp_custom_anchor(cx, top, work, pill_h_px);
                    let work_h = (work.bottom - work.top) as f32;
                    self.expand_upward = (clamped_top - work.top) as f32 > work_h * 0.62;
                    self.win_x = clamped_cx - phys_w / 2;
                    if self.expand_upward {
                        self.win_y = clamped_top + pill_h_px + edge_px - phys_h;
                    } else {
                        self.win_y = clamped_top - edge_px;
                    }
                } else {
                    self.expand_upward = false;
                    self.win_x = work.left + (work.right - work.left - phys_w) / 2;
                    self.win_y =
                        work.top + (self.config.top_margin.max(0) as f32 * scale).round() as i32
                            - edge_px;
                }
            }
            _ => {
                self.expand_upward = false;
                self.win_x = work.left + (work.right - work.left - phys_w) / 2;
                self.win_y =
                    work.top + (self.config.top_margin.max(0) as f32 * scale).round() as i32
                        - edge_px;
            }
        }
        self.ensure_animating();
        self.present();
    }

    fn reassert_topmost(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    fn on_display_or_driver_reset(&mut self) {
        self.needs_surface_recovery = self.renderer.recreate_render_target().is_err();
        self.apply_position_from_config();
        self.reassert_topmost();
        self.present();
    }

    fn refresh_environment(&mut self) {
        if self.dragging {
            return;
        }
        // 0. Retry Direct2D surface recovery after GPU driver reinstall / TDR / display reset
        if self.needs_surface_recovery && self.renderer.recreate_render_target().is_ok() {
            self.needs_surface_recovery = false;
            self.apply_position_from_config();
            self.reassert_topmost();
            self.present();
        }
        // 1. Follow active monitor across multi-monitor setups (when using top_center / bottom_right)
        if self.config.follow_active_monitor && self.config.position_mode != "custom" {
            let active_mon = active_monitor_handle(self.hwnd);
            if active_mon != self.current_monitor {
                self.current_monitor = active_mon;
                let mon_dpi = monitor_dpi(active_mon);
                let _ = self.renderer.set_dpi(mon_dpi);
                let work = self.active_work_area();
                let scale = self.renderer.dpi_scale();
                let (phys_w, phys_h) = self.renderer.phys_size();
                let edge_px = (PILL_EDGE_PAD * scale).round() as i32;
                if self.config.position_mode == "bottom_right" {
                    self.expand_upward = true;
                    self.win_x = work.right - phys_w - (12.0 * scale).round() as i32;
                    self.win_y = work.bottom - phys_h - (6.0 * scale).round() as i32;
                } else {
                    self.expand_upward = false;
                    self.win_x = work.left + (work.right - work.left - phys_w) / 2;
                    self.win_y =
                        work.top + (self.config.top_margin.max(0) as f32 * scale).round() as i32
                            - edge_px;
                }
                self.present();
            }
        }

        // 2. Detect fullscreen exclusive/borderless window on our current monitor
        let occluded = if self.config.auto_hide_fullscreen {
            is_fullscreen_on_monitor(self.hwnd, self.current_monitor)
        } else {
            false
        };
        if occluded != self.fullscreen_occluded {
            self.fullscreen_occluded = occluded;
            self.ensure_animating();
        }
    }

    fn save_config(&self) {
        self.config.save(&self.config_path);
    }

    fn save_history_if_enabled(&mut self) {
        if !self.config.persist_history {
            return;
        }
        save_history(
            &self.history_path,
            &mut self.history,
            self.config.history_limit,
            self.config.history_max_mb,
        );
    }

    fn current_cw_dir(&self) -> Option<PathBuf> {
        if !self.config.capswriter_dir.is_empty() {
            let p = PathBuf::from(&self.config.capswriter_dir);
            if p.is_dir() {
                return Some(p);
            }
        }
        resolve_client_log_path(&self.config.capswriter_dir, &self.config.log_file).0
    }

    fn ensure_animating(&mut self) {
        self.last_tick = Instant::now();
        if !self.anim_running {
            self.anim_running = true;
            unsafe {
                SetTimer(self.hwnd, TIMER_ANIM, 16, None);
            }
        }
    }

    fn stop_animating(&mut self) {
        if self.anim_running {
            self.anim_running = false;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_ANIM);
            }
            trim_working_set();
        }
    }

    fn target_pill_size(&self) -> (f32, f32) {
        match self.state {
            IslandState::Recording => {
                let badge = if self.hotkey_label.is_empty() {
                    0.0
                } else {
                    (self.hotkey_label.len() as f32 * 7.5 + 12.0).clamp(28.0, 46.0)
                };
                (194.0 + badge, 40.0)
            }
            IslandState::Transcribing => (132.0, 36.0),
            IslandState::Result => {
                let title = format_result_pill_title(self.result_refined, self.result_latency);
                let w = (self.renderer.measure_pill_text(&title) + 46.0).clamp(136.0, 230.0);
                (w, 34.0)
            }
            IslandState::Warning => {
                let w = (self.renderer.measure_pill_text(&self.warning_text) + 46.0)
                    .clamp(142.0, 300.0);
                (w, 34.0)
            }
            IslandState::Busy => {
                let w = (self.renderer.measure_pill_text(&self.busy_text) + 52.0)
                    .clamp(156.0, 300.0);
                (w, 36.0)
            }
            IslandState::Notice => {
                let w = (self.renderer.measure_pill_text(&self.notice_text) + 48.0)
                    .clamp(136.0, 280.0);
                (w, 34.0)
            }
            IslandState::Idle => {
                if self.models_open {
                    (118.0, 34.0)
                } else if self.history_open {
                    let title = format!("识别历史 ({})", self.history.len());
                    let w = (self.renderer.measure_pill_text(&title) + 34.0).max(128.0);
                    (w, 34.0)
                } else {
                    let label = format_idle_label(&self.hotkey_label, self.history.len());
                    let w = (self.renderer.measure_pill_text(&label) + 34.0).clamp(86.0, 176.0);
                    (w, 28.0)
                }
            }
        }
    }

    fn target_card_size(&self) -> (f32, f32, bool) {
        if self.models_open {
            let rows = self.model_rows_cache.len().max(1) as f32;
            let h = 38.0 + 12.0 + rows * MODEL_ROW_H + 36.0;
            return (MODELS_CARD_W, h, true);
        }
        if self.history_open {
            let visible = self.history.len().clamp(1, MAX_VISIBLE_HISTORY);
            let h = if self.history.is_empty() {
                102.0
            } else {
                44.0 + visible as f32 * 40.0
            };
            return (396.0, h.min(344.0), true);
        }
        if self.state == IslandState::Result && !self.result_text.is_empty() {
            let pad_x = 18.0;
            let single = self.renderer.measure_body_single_line(&self.result_text)
                + pad_x * 2.0
                + 12.0;
            let cw = single.clamp(276.0, 420.0);
            let full_h = self
                .renderer
                .measure_body_wrapped_height(&self.result_text, cw - pad_x * 2.0);
            let visible_h = full_h.clamp(24.0, RESULT_BODY_MAX_H);
            let ch = 16.0 + visible_h + 44.0;
            return (cw, ch, true);
        }
        (self.cur_card_w, self.cur_card_h, false)
    }

    fn recompute_result_scroll_bounds(&mut self) {
        if self.result_text.is_empty() {
            self.result_scroll = 0.0;
            self.result_max_scroll = 0.0;
            return;
        }
        let pad_x = 18.0;
        let single = self.renderer.measure_body_single_line(&self.result_text) + pad_x * 2.0 + 12.0;
        let cw = single.clamp(276.0, 420.0);
        let raw_h = self
            .renderer
            .measure_body_wrapped_height(&self.result_text, cw - pad_x * 2.0);
        if raw_h > RESULT_BODY_MAX_H + 2.0 {
            // Re-measure accounting for 10px scrollbar gutter
            let full_h = self
                .renderer
                .measure_body_wrapped_height(&self.result_text, cw - pad_x * 2.0 - 10.0);
            let viewport_h = RESULT_BODY_MAX_H + 6.0;
            self.result_max_scroll = (full_h - viewport_h + 6.0).max(0.0);
        } else {
            self.result_max_scroll = 0.0;
        }
        self.result_scroll = self.result_scroll.clamp(0.0, self.result_max_scroll);
    }

    fn target_opacity(&self) -> f32 {
        if self.state != IslandState::Idle
            || self.history_open
            || self.models_open
            || self.hovering_surface
            || self.dragging
        {
            return 1.0;
        }
        if self.config.hide_when_idle
            || (self.config.auto_hide_fullscreen && self.fullscreen_occluded)
        {
            return 0.0;
        }
        self.config.idle_opacity.clamp(0.25, 1.0)
    }

    fn on_tick(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_tick = now;

        if matches!(self.state, IslandState::Warning | IslandState::Notice) {
            if let Some(until) = self.temp_state_until {
                if now >= until {
                    self.state = IslandState::Idle;
                    self.temp_state_until = None;
                }
            }
        }

        if self.state == IslandState::Result && self.config.result_duration_sec > 0.0 {
            if !self.hovering_surface {
                self.result_remaining_sec -= dt;
                if self.result_remaining_sec <= 0.0 {
                    self.state = IslandState::Idle;
                }
            }
        }

        if let Some(until) = self.copied_until {
            if now >= until {
                self.copied_until = None;
                self.copied_history_idx = None;
            }
        }

        if let Some((_, until)) = &self.confirm_delete {
            if now >= *until {
                self.confirm_delete = None;
            }
        }

        let (tgt_pw, tgt_ph) = self.target_pill_size();
        let ease = 1.0 - (-16.0 * dt).exp();
        self.cur_pill_w += (tgt_pw - self.cur_pill_w) * ease;
        self.cur_pill_h += (tgt_ph - self.cur_pill_h) * ease;

        let tgt_op = self.target_opacity();
        let op_ease = 1.0 - (-12.0 * dt).exp();
        self.cur_opacity += (tgt_op - self.cur_opacity) * op_ease;

        let (tgt_cw, tgt_ch, show_card) = self.target_card_size();
        let tgt_prog = if show_card { 1.0 } else { 0.0 };
        let card_ease = 1.0 - (-15.0 * dt).exp();
        self.cur_card_prog += (tgt_prog - self.cur_card_prog) * card_ease;
        if show_card {
            self.cur_card_w += (tgt_cw - self.cur_card_w) * ease;
            self.cur_card_h += (tgt_ch - self.cur_card_h) * ease;
        }

        if self.state == IslandState::Recording {
            self.pulse_phase = (self.pulse_phase + dt * 4.2) % (2.0 * PI);
            self.bars = self.audio_capturer.sample_bars(self.demo_active);
        } else if matches!(self.state, IslandState::Transcribing | IslandState::Busy) {
            self.spin_angle = (self.spin_angle + dt * 310.0) % 360.0;
        }

        self.present();

        let card_settled = !show_card
            || ((self.cur_card_w - tgt_cw).abs() < 0.4 && (self.cur_card_h - tgt_ch).abs() < 0.4);
        let settled = self.state == IslandState::Idle
            && self.copied_until.is_none()
            && self.confirm_delete.is_none()
            && card_settled
            && (self.cur_pill_w - tgt_pw).abs() < 0.35
            && (self.cur_pill_h - tgt_ph).abs() < 0.35
            && (self.cur_opacity - tgt_op).abs() < 0.01
            && (self.cur_card_prog - tgt_prog).abs() < 0.01;

        if settled {
            self.cur_pill_w = tgt_pw;
            self.cur_pill_h = tgt_ph;
            self.cur_opacity = tgt_op;
            self.cur_card_prog = tgt_prog;
            if show_card {
                self.cur_card_w = tgt_cw;
                self.cur_card_h = tgt_ch;
            }
            self.present();
            self.stop_animating();
        }
    }

    fn present(&mut self) {
        let now = Instant::now();
        let dots_phase = (now.elapsed().as_millis() / 330) as usize
            + (self.spin_angle as usize / 95);
        let mirror_label = mirror_display_name(&self.config.model_mirror);
        let confirm_del = self.confirm_delete.as_ref().map(|(id, _)| id.as_str());
        let snap = RenderSnapshot {
            theme: self.theme,
            state: self.state,
            log_connected: self.log_connected,
            hotkey_label: &self.hotkey_label,
            warning_text: &self.warning_text,
            busy_text: &self.busy_text,
            notice_text: &self.notice_text,
            result_text: &self.result_text,
            result_latency: self.result_latency,
            result_refined: self.result_refined,
            result_duration_sec: self.config.result_duration_sec,
            result_remaining_sec: self.result_remaining_sec,
            result_scroll: self.result_scroll,
            result_max_scroll: self.result_max_scroll,
            history: &self.history,
            history_open: self.history_open,
            history_scroll: self.history_scroll,
            models_open: self.models_open,
            model_rows: &self.model_rows_cache,
            model_mirror_label: mirror_label,
            model_total_disk: &self.model_total_disk_cache,
            confirm_delete_id: confirm_del,
            cur_pill_w: self.cur_pill_w,
            cur_pill_h: self.cur_pill_h,
            cur_opacity: self.cur_opacity,
            cur_card_prog: self.cur_card_prog,
            cur_card_w: self.cur_card_w,
            cur_card_h: self.cur_card_h,
            expand_upward: self.expand_upward,
            pulse_phase: self.pulse_phase,
            spin_angle: self.spin_angle,
            rec_elapsed_sec: self.rec_start_ts.elapsed().as_secs() as u32,
            dots_phase,
            bars: self.bars,
            hover_x: self.hover_x,
            hover_y: self.hover_y,
            hovering_surface: self.hovering_surface,
            copied_active: self.copied_until.map(|u| now < u).unwrap_or(false),
            copied_history_idx: self.copied_history_idx,
        };
        let (hits, ok) = self
            .renderer
            .render_and_present(self.hwnd, self.win_x, self.win_y, &snap);
        self.hits = hits;
        if !ok {
            self.needs_surface_recovery = true;
        }
    }

    // ---------- Standalone Model Manager & ASR lifecycle ----------

    fn refresh_models_cache(&mut self) {
        let mut rows = Vec::with_capacity(MODEL_CATALOG.len());
        let mut total_bytes = 0u64;

        for spec in MODEL_CATALOG {
            let installed = is_model_installed(&self.models_dir, spec);
            let disk_bytes = if installed {
                dir_size_bytes(&model_dir_for(&self.models_dir, spec.id))
            } else {
                0
            };
            total_bytes += disk_bytes;
            let (dl_prog, dl_lbl) = match self.downloads.get(spec.id) {
                Some((p, l, _)) => (Some(*p), l.clone()),
                None => (None, String::new()),
            };
            rows.push(ModelRowState {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                tag: spec.tag.to_string(),
                approx_mb: spec.approx_mb,
                engine_ready: spec.engine_ready,
                installed,
                disk_bytes,
                is_active: self.loaded_model_id.as_deref() == Some(spec.id),
                is_loading: self.loading_model_id.as_deref() == Some(spec.id),
                download_progress: dl_prog,
                download_label: dl_lbl,
            });
        }

        self.model_rows_cache = rows;
        self.model_total_disk_cache = format_bytes(total_bytes);

        if self.config.is_standalone() {
            if let Some(ref lid) = self.loading_model_id {
                let name = find_spec(lid).map(|s| s.name).unwrap_or(lid);
                self.log_connected = false;
                self.tray.set_status(format!("正在加载：{name}"));
            } else if let Some(ref aid) = self.loaded_model_id {
                let name = find_spec(aid).map(|s| s.name).unwrap_or(aid);
                self.log_connected = true;
                self.tray.set_status(format!("已就绪：{name}"));
            } else {
                self.log_connected = false;
                let any_installed = self
                    .model_rows_cache
                    .iter()
                    .any(|r| r.installed && r.engine_ready);
                if any_installed {
                    self.tray.set_status("模型未加载 · 打开「模型管理」切换".into());
                } else {
                    self.tray.set_status("未安装模型 · 打开「模型管理」下载".into());
                }
            }
        }
    }

    fn auto_load_startup_model(&mut self) {
        let preferred = self.config.active_model.clone();
        if let Some(spec) = find_spec(&preferred) {
            if spec.engine_ready && is_model_installed(&self.models_dir, spec) {
                self.activate_model(&preferred);
                return;
            }
        }
        for spec in MODEL_CATALOG {
            if spec.engine_ready && is_model_installed(&self.models_dir, spec) {
                self.activate_model(spec.id);
                return;
            }
        }
        // First run with no installed model yet: pop open the Models Drawer cleanly.
        self.models_open = true;
        self.refresh_models_cache();
        self.ensure_animating();
    }

    fn activate_model(&mut self, model_id: &str) {
        let Some(spec) = find_spec(model_id) else {
            self.on_warning("未知模型".into(), 2.4);
            return;
        };
        if !spec.engine_ready {
            self.on_warning("该引擎将在下一阶段支持".into(), 2.4);
            return;
        }
        if !is_model_installed(&self.models_dir, spec) {
            self.on_warning("模型文件不完整，请重新下载或导入".into(), 2.6);
            return;
        }
        self.config.active_model = model_id.to_string();
        self.save_config();
        let mdir = model_dir_for(&self.models_dir, model_id);
        self.asr_worker.load_model(
            model_id.to_string(),
            mdir,
            self.runtime_dir.clone(),
            self.config.use_gpu,
        );
    }

    fn start_model_download(&mut self, model_id: String) {
        if self.downloads.contains_key(&model_id) {
            return;
        }
        let hwnd_raw = self.hwnd.0 as isize;
        let q = Arc::clone(&self.queue);
        let cancel = spawn_model_download(
            self.models_dir.clone(),
            model_id.clone(),
            self.config.model_mirror.clone(),
            move |ev| {
                post_app_event(hwnd_raw, &q, AppEvent::Model(ev));
            },
        );
        self.downloads
            .insert(model_id, (0.0, "正在连接下载源...".into(), cancel));
        self.refresh_models_cache();
        self.present();
    }

    fn apply_standalone_hotkey(&mut self, key: &str, hold_mode: bool) {
        self.config.hotkey = key.to_string();
        self.config.hold_mode = hold_mode;
        self.hotkey_label = self.config.display_hotkey();
        self.hotkey_hook.update(
            &self.config.hotkey,
            self.config.hold_mode,
            self.config.suppress_hotkey,
            self.config.is_standalone(),
        );
        self.save_config();
        let mode_str = if hold_mode { "长按说话" } else { "单击切换" };
        self.on_notice(format!("快捷键已设为 {}（{mode_str}）", self.hotkey_label), 2.2);
    }

    fn switch_app_mode(&mut self, standalone: bool) {
        if self.config.is_standalone() == standalone {
            return;
        }
        self.audio_capturer.stop_discard();
        self.hotkey_hook.force_reset_recording();
        if standalone {
            self.config.app_mode = "standalone".into();
            self.hotkey_label = self.config.display_hotkey();
            ensure_default_hot_files(&self.hot_path, &self.hot_rule_path);
            self.hotwords
                .bind_files(self.hot_path.clone(), self.hot_rule_path.clone());
            self.hotkey_hook.update(
                &self.config.hotkey,
                self.config.hold_mode,
                self.config.suppress_hotkey,
                true,
            );
            self.save_config();
            self.refresh_models_cache();
            self.auto_load_startup_model();
            self.on_notice("已切换到内置 Rust 离线引擎模式".into(), 2.2);
        } else {
            self.config.app_mode = "companion".into();
            self.models_open = false;
            self.hotkey_hook.update(
                &self.config.hotkey,
                self.config.hold_mode,
                self.config.suppress_hotkey,
                false,
            );
            self.asr_worker.unload_model();
            let (cw_dir, log_path) =
                resolve_client_log_path(&self.config.capswriter_dir, &self.config.log_file);
            let hints = detect_client_settings(cw_dir.as_deref());
            self.hotkey_label = if !self.config.hotkey_label.is_empty() {
                self.config.hotkey_label.clone()
            } else if !hints.hotkey.is_empty() {
                hints.hotkey
            } else {
                "Caps".into()
            };
            self.monitor.set_log_path(log_path);
            self.save_config();
            self.on_notice("已切换到旧版 CapsWriter 伴侣模式".into(), 2.2);
        }
    }

    // ---------- State transitions ----------

    fn on_recording_started(&mut self, hotkey: String) {
        self.refresh_environment();
        self.reassert_topmost();
        if !hotkey.is_empty() && self.config.hotkey_label.is_empty() {
            self.hotkey_label = hotkey;
        }
        self.history_open = false;
        self.models_open = false;
        self.state = IslandState::Recording;
        self.rec_start_ts = Instant::now();
        let record_audio = self.config.is_standalone() && !self.demo_active;
        self.audio_capturer.start(record_audio);
        if self.config.enable_sound_cue && !self.demo_active {
            sound::play_start_cue();
        }
        self.tray.set_state(TrayState::Recording);
        self.ensure_animating();
    }

    fn on_recording_cancelled(&mut self) {
        self.audio_capturer.stop_discard();
        if self.state == IslandState::Recording {
            self.state = IslandState::Idle;
        }
        self.tray.set_state(TrayState::Idle);
        self.ensure_animating();
    }

    fn on_transcribing_started(&mut self) {
        self.audio_capturer.stop_discard();
        self.history_open = false;
        self.models_open = false;
        self.state = IslandState::Transcribing;
        if self.config.enable_sound_cue && !self.demo_active {
            sound::play_stop_cue();
        }
        self.tray.set_state(TrayState::Transcribing);
        self.ensure_animating();
    }

    fn on_result_received(&mut self, text: String, latency: f32, persist: bool) {
        self.audio_capturer.stop_discard();
        let clean = text.trim().to_string();
        if clean.is_empty() {
            self.on_warning("未检测到语音".into(), 1.5);
            return;
        }
        self.result_text = clean.clone();
        self.result_latency = latency;
        self.result_refined = false;
        self.result_scroll = 0.0;
        self.recompute_result_scroll_bounds();
        self.history_open = false;
        self.models_open = false;
        self.state = IslandState::Result;
        self.result_remaining_sec = self.config.result_duration_sec;

        self.history.insert(
            0,
            HistoryItem {
                text: clean,
                timestamp: current_hms(),
                latency,
                refined: false,
            },
        );
        let limit = self.config.history_limit.max(1);
        if self.history.len() > limit {
            self.history.truncate(limit);
        }
        self.history_scroll = 0;
        if persist {
            self.save_history_if_enabled();
        }
        self.tray.set_state(TrayState::Idle);
        self.ensure_animating();
    }

    fn on_result_refined(&mut self, text: String, llm_polished: bool) {
        let clean = text.trim().to_string();
        if clean.is_empty() {
            return;
        }
        self.result_text = clean.clone();
        self.result_refined = llm_polished;
        self.recompute_result_scroll_bounds();
        if let Some(first) = self.history.first_mut() {
            first.text = clean;
            first.refined = llm_polished;
        }
        self.save_history_if_enabled();
        self.ensure_animating();
    }

    fn on_warning(&mut self, msg: String, duration_sec: f32) {
        self.audio_capturer.stop_discard();
        self.warning_text = msg;
        self.state = IslandState::Warning;
        self.temp_state_until = Some(Instant::now() + Duration::from_secs_f32(duration_sec));
        self.tray.set_state(TrayState::Warning);
        self.ensure_animating();
    }

    fn on_busy(&mut self, msg: String) {
        self.audio_capturer.stop_discard();
        self.history_open = false;
        self.busy_text = msg;
        self.state = IslandState::Busy;
        self.tray.set_state(TrayState::Transcribing);
        self.ensure_animating();
    }

    fn on_notice(&mut self, msg: String, duration_sec: f32) {
        self.audio_capturer.stop_discard();
        self.history_open = false;
        self.notice_text = msg;
        self.state = IslandState::Notice;
        self.temp_state_until = Some(Instant::now() + Duration::from_secs_f32(duration_sec));
        self.tray.set_state(TrayState::Idle);
        self.ensure_animating();
    }

    fn toggle_history(&mut self) {
        if matches!(
            self.state,
            IslandState::Recording | IslandState::Transcribing | IslandState::Busy
        ) {
            return;
        }
        self.models_open = false;
        self.history_open = !self.history_open;
        if self.history_open {
            self.state = IslandState::Idle;
            self.history_scroll = 0;
        }
        self.ensure_animating();
    }

    fn toggle_models(&mut self) {
        if matches!(self.state, IslandState::Recording | IslandState::Transcribing) {
            return;
        }
        self.history_open = false;
        self.models_open = !self.models_open;
        if self.models_open {
            self.refresh_models_cache();
            if !matches!(self.state, IslandState::Busy) {
                self.state = IslandState::Idle;
            }
        } else {
            self.confirm_delete = None;
        }
        self.ensure_animating();
    }

    fn dismiss_card(&mut self) {
        self.history_open = false;
        self.models_open = false;
        self.confirm_delete = None;
        if matches!(
            self.state,
            IslandState::Result | IslandState::Warning | IslandState::Notice
        ) {
            self.state = IslandState::Idle;
        }
        self.ensure_animating();
    }

    fn run_demo_sequence(&mut self) {
        self.demo_active = true;
        let hk = self.hotkey_label.clone();
        self.on_recording_started(hk);
        unsafe {
            SetTimer(self.hwnd, TIMER_DEMO_STEP1, 2800, None);
        }
    }

    fn handle_hotkey_event(&mut self, evt: HotkeyEvent) {
        if !self.config.is_standalone() {
            return;
        }
        self.demo_active = false;
        match evt {
            HotkeyEvent::Start => {
                if self.loading_model_id.is_some() {
                    self.hotkey_hook.force_reset_recording();
                    self.on_warning("模型正在加载，请稍候...".into(), 2.0);
                    return;
                }
                if self.loaded_model_id.is_none() {
                    self.hotkey_hook.force_reset_recording();
                    self.models_open = true;
                    self.refresh_models_cache();
                    self.on_warning("请先下载或导入离线语音模型".into(), 2.6);
                    return;
                }
                let hk = self.config.display_hotkey();
                self.on_recording_started(hk);
            }
            HotkeyEvent::Cancel => {
                self.on_recording_cancelled();
            }
            HotkeyEvent::Stop => {
                if self.state != IslandState::Recording {
                    return;
                }
                match self.audio_capturer.stop_and_take_16k() {
                    Ok(audio) => {
                        if audio.len() < 1600 {
                            self.on_warning("录音时间太短".into(), 1.4);
                            return;
                        }
                        self.on_transcribing_started();
                        self.asr_worker.transcribe(
                            audio,
                            self.config.asr_language.clone(),
                            self.config.asr_context.clone(),
                        );
                    }
                    Err(err) => {
                        self.on_warning(err, 2.6);
                    }
                }
            }
        }
    }

    fn handle_model_event(&mut self, evt: ModelEvent) {
        match evt {
            ModelEvent::Loading { model_id, name } => {
                self.loading_model_id = Some(model_id);
                self.loaded_model_id = None;
                self.refresh_models_cache();
                self.on_busy(format!("正在加载 {name}..."));
            }
            ModelEvent::Loaded { model_id, name } => {
                self.loading_model_id = None;
                self.loaded_model_id = Some(model_id);
                self.refresh_models_cache();
                self.on_notice(format!("已就绪：{name}"), 2.2);
            }
            ModelEvent::LoadFailed { model_id: _, error } => {
                self.loading_model_id = None;
                self.loaded_model_id = None;
                self.refresh_models_cache();
                self.on_warning(format!("模型加载失败：{error}"), 4.0);
            }
            ModelEvent::Unloaded => {
                self.loading_model_id = None;
                self.loaded_model_id = None;
                self.refresh_models_cache();
                if self.state == IslandState::Busy {
                    self.state = IslandState::Idle;
                }
                self.present();
            }
            ModelEvent::Transcribed(res) => {
                let mut text = res.text.trim().to_string();
                if !text.is_empty() {
                    if self.config.enable_itn {
                        text = itn::chinese_to_num(&text);
                    }
                    self.hotwords.set_threshold(self.config.hotword_thresh);
                    self.hotwords.reload_if_changed();
                    text = self.hotwords.apply(
                        &text,
                        self.config.enable_hotwords,
                        self.config.enable_hot_rules,
                    );
                    text = itn::format_cjk_ascii_spacing(&text);
                    text = output::strip_trailing_punc(
                        &text,
                        &self.config.trash_punc,
                        self.config.trash_punc_thresh,
                    );
                }
                if !text.is_empty() {
                    let out_txt = text.clone();
                    let paste_mode = self.config.paste_mode;
                    let paste_apps = self.config.paste_apps.clone();
                    std::thread::spawn(move || {
                        output::output_text(&out_txt, paste_mode, &paste_apps);
                    });
                }
                self.on_result_received(text, res.latency_sec, true);
            }
            ModelEvent::TranscribeError(err) => {
                self.on_warning(err, 3.0);
            }
            ModelEvent::DownloadProgress {
                model_id,
                progress,
                label,
            } => {
                if let Some(entry) = self.downloads.get_mut(&model_id) {
                    entry.0 = progress;
                    entry.1 = label;
                }
                self.refresh_models_cache();
                self.present();
            }
            ModelEvent::DownloadFinished {
                model_id,
                ok,
                message,
            } => {
                self.downloads.remove(&model_id);
                self.refresh_models_cache();
                if ok {
                    if self.loaded_model_id.is_none() && self.loading_model_id.is_none() {
                        self.activate_model(&model_id);
                    } else {
                        self.on_notice(message, 2.6);
                    }
                } else {
                    self.on_warning(message, 3.4);
                }
            }
            ModelEvent::Deleted {
                model_id: _,
                ok,
                message,
            } => {
                self.confirm_delete = None;
                self.refresh_models_cache();
                if ok {
                    self.on_notice(message, 2.2);
                } else {
                    self.on_warning(message, 3.0);
                }
            }
        }
    }

    fn drain_app_events(&mut self) {
        let drained: Vec<AppEvent> = {
            let Ok(mut q) = self.queue.lock() else {
                return;
            };
            q.drain(..).collect()
        };

        for evt in drained {
            match evt {
                AppEvent::Hotkey(he) => self.handle_hotkey_event(he),
                AppEvent::Model(me) => self.handle_model_event(me),
                AppEvent::Monitor(me) => {
                    if self.config.is_standalone() {
                        continue;
                    }
                    match me {
                        MonitorEvent::RecordingStart { hotkey } => {
                            self.on_recording_started(hotkey)
                        }
                        MonitorEvent::RecordingCancel => self.on_recording_cancelled(),
                        MonitorEvent::TranscribingStart => self.on_transcribing_started(),
                        MonitorEvent::Result { text, latency } => {
                            self.on_result_received(text, latency, true)
                        }
                        MonitorEvent::ResultRefined { text, llm_polished } => {
                            self.on_result_refined(text, llm_polished)
                        }
                        MonitorEvent::Warning { message } => {
                            if !self.controller.is_busy() {
                                self.on_warning(message, 2.6);
                            }
                        }
                        MonitorEvent::ServerConnected => {
                            self.tray.set_state(TrayState::Idle);
                        }
                        MonitorEvent::StatusChanged { connected, label } => {
                            self.log_connected = connected;
                            self.tray.set_status(label);
                            self.present();
                        }
                    }
                }
                AppEvent::Ipc(cmd) => {
                    if cmd == "QUIT" {
                        self.quit();
                        return;
                    } else if cmd == "PING" {
                        self.on_notice("CapsWriter-Island 运行中".into(), 1.8);
                    }
                }
                AppEvent::RestartFinished(ok, msg) => {
                    if ok {
                        self.on_notice(msg, 2.4);
                    } else {
                        self.on_warning(msg, 3.0);
                    }
                }
            }
        }
    }

    fn trigger_restart(&mut self, include_server: bool, launch_only: bool) {
        let hwnd_raw = self.hwnd.0 as isize;
        let q_done = Arc::clone(&self.queue);
        let dir = self.current_cw_dir();
        let mut started_label = None;
        self.controller.restart(
            dir,
            include_server,
            launch_only,
            |label| {
                started_label = Some(label);
            },
            move |ok, msg| {
                post_app_event(hwnd_raw, &q_done, AppEvent::RestartFinished(ok, msg));
            },
        );
        if let Some(label) = started_label {
            self.on_busy(label);
        }
    }

    fn open_cw_file(&mut self, rel: &str) {
        let Some(cw) = self.current_cw_dir() else {
            self.on_warning("未找到 CapsWriter 目录".into(), 2.4);
            return;
        };
        let target = if rel == "." { cw } else { cw.join(rel) };
        if !open_path_in_shell(&target) {
            self.on_warning(format!("未找到：{rel}"), 2.4);
        }
    }

    fn open_local_file(&mut self, path: &Path, label: &str) {
        if !open_path_in_shell(path) {
            self.on_warning(format!("未找到：{label}"), 2.4);
        }
    }

    fn show_menu_at_cursor(&mut self) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let cw_running = if self.config.is_standalone() {
            false
        } else {
            is_capswriter_running()
        };
        let items = build_island_menu_items(
            self.tray.status_text(),
            self.log_connected,
            cw_running,
            &self.config,
            is_autostart_enabled(),
            self.controller.is_busy(),
        );
        let cmd = show_modern_context_menu(self.hwnd, pt, self.theme, items);
        self.handle_menu_command(cmd);
    }

    fn handle_menu_command(&mut self, cmd: u32) {
        match cmd {
            CMD_TOGGLE_MODELS => self.toggle_models(),
            CMD_TOGGLE_HISTORY => self.toggle_history(),
            CMD_OPEN_HOT => {
                if self.config.is_standalone() {
                    ensure_default_hot_files(&self.hot_path, &self.hot_rule_path);
                    let p = self.hot_path.clone();
                    self.open_local_file(&p, "hot.txt");
                } else {
                    self.open_cw_file("hot.txt");
                }
            }
            CMD_OPEN_HOT_RULE => {
                if self.config.is_standalone() {
                    ensure_default_hot_files(&self.hot_path, &self.hot_rule_path);
                    let p = self.hot_rule_path.clone();
                    self.open_local_file(&p, "hot-rule.txt");
                } else {
                    self.open_cw_file("hot-rule.txt");
                }
            }
            CMD_OPEN_HOT_SERVER => self.open_cw_file("hot-server.txt"),
            CMD_OPEN_CFG_CLIENT => self.open_cw_file("config_client.py"),
            CMD_OPEN_CFG_SERVER => self.open_cw_file("config_server.py"),
            CMD_OPEN_CW_DIR => self.open_cw_file("."),
            CMD_OPEN_MODELS_DIR => {
                let _ = std::fs::create_dir_all(&self.models_dir);
                let p = self.models_dir.clone();
                self.open_local_file(&p, "models");
            }
            CMD_OPEN_APP_DIR => {
                let p = IslandConfig::base_dir_for(&self.config_path);
                self.open_local_file(&p, "程序目录");
            }
            CMD_HK_CAPS_HOLD => self.apply_standalone_hotkey("caps_lock", true),
            CMD_HK_CAPS_TOGGLE => self.apply_standalone_hotkey("caps_lock", false),
            CMD_HK_RALT_TOGGLE => self.apply_standalone_hotkey("ralt", false),
            CMD_HK_X2_HOLD => self.apply_standalone_hotkey("x2", true),
            CMD_TOGGLE_USE_GPU => {
                self.config.use_gpu = !self.config.use_gpu;
                self.save_config();
                if let Some(aid) = self.loaded_model_id.clone() {
                    self.activate_model(&aid);
                } else {
                    let msg = if self.config.use_gpu {
                        "已开启 GPU 硬件加速"
                    } else {
                        "已切换为纯 CPU 推理"
                    };
                    self.on_notice(msg.into(), 2.0);
                }
            }
            CMD_TOGGLE_ITN => {
                self.config.enable_itn = !self.config.enable_itn;
                self.save_config();
            }
            CMD_TOGGLE_PASTE_MODE => {
                self.config.paste_mode = !self.config.paste_mode;
                self.save_config();
            }
            CMD_MODE_STANDALONE => self.switch_app_mode(true),
            CMD_MODE_COMPANION => self.switch_app_mode(false),
            CMD_RESTART_ALL => {
                let launch_only = !is_capswriter_running();
                self.trigger_restart(true, launch_only);
            }
            CMD_RESTART_CLIENT => self.trigger_restart(false, false),
            CMD_DEMO => self.run_demo_sequence(),
            CMD_POS_TOP_CENTER => {
                self.config.position_mode = "top_center".into();
                self.config.custom_x = None;
                self.config.custom_y = None;
                self.apply_position_from_config();
                self.save_config();
            }
            CMD_POS_BOTTOM_RIGHT => {
                self.config.position_mode = "bottom_right".into();
                self.config.custom_x = None;
                self.config.custom_y = None;
                self.apply_position_from_config();
                self.save_config();
            }
            CMD_THEME_DARK => {
                self.config.theme = "dark".into();
                self.theme = get_theme("dark");
                self.save_config();
                self.present();
            }
            CMD_THEME_LIGHT => {
                self.config.theme = "light".into();
                self.theme = get_theme("light");
                self.save_config();
                self.present();
            }
            CMD_DUR_3 => {
                self.config.result_duration_sec = 3.0;
                self.save_config();
            }
            CMD_DUR_5 => {
                self.config.result_duration_sec = 5.0;
                self.save_config();
            }
            CMD_DUR_8 => {
                self.config.result_duration_sec = 8.0;
                self.save_config();
            }
            CMD_DUR_0 => {
                self.config.result_duration_sec = 0.0;
                self.save_config();
            }
            CMD_TOGGLE_HIDE_IDLE => {
                self.config.hide_when_idle = !self.config.hide_when_idle;
                self.save_config();
                self.ensure_animating();
            }
            CMD_TOGGLE_FULLSCREEN_HIDE => {
                self.config.auto_hide_fullscreen = !self.config.auto_hide_fullscreen;
                self.save_config();
                self.refresh_environment();
                self.ensure_animating();
            }
            CMD_TOGGLE_FOLLOW_MONITOR => {
                self.config.follow_active_monitor = !self.config.follow_active_monitor;
                self.save_config();
                self.apply_position_from_config();
            }
            CMD_TOGGLE_AUDIO_METER => {
                self.config.enable_audio_meter = !self.config.enable_audio_meter;
                self.audio_capturer
                    .set_meter_enabled(self.config.enable_audio_meter);
                self.save_config();
            }
            CMD_TOGGLE_SOUND_CUE => {
                self.config.enable_sound_cue = !self.config.enable_sound_cue;
                self.save_config();
                if self.config.enable_sound_cue {
                    sound::play_start_cue();
                }
            }
            CMD_TOGGLE_PERSIST_HISTORY => {
                self.config.persist_history = !self.config.persist_history;
                self.save_config();
                if self.config.persist_history {
                    self.save_history_if_enabled();
                }
            }
            CMD_TOGGLE_AUTO_LAUNCH_CW => {
                self.config.auto_launch_capswriter = !self.config.auto_launch_capswriter;
                self.save_config();
            }
            CMD_TOGGLE_AUTOSTART => {
                let target = !is_autostart_enabled();
                let _ = set_autostart(target);
            }
            CMD_SELECT_DIR => {
                if let Some(dir) =
                    pick_folder_dialog(self.hwnd, w!("选择 CapsWriter-Offline 安装目录"))
                {
                    self.config.capswriter_dir = dir.to_string_lossy().to_string();
                    self.config.log_file.clear();
                    self.save_config();
                    let hints = detect_client_settings(Some(&dir));
                    if !hints.hotkey.is_empty() && self.config.hotkey_label.is_empty() {
                        self.hotkey_label = hints.hotkey;
                    }
                    self.monitor
                        .set_log_path(Some(dir.join("logs").join("client_latest.log")));
                    self.present();
                }
            }
            CMD_QUIT => self.quit(),
            _ => {}
        }
    }

    fn try_rediscover(&mut self) {
        if self.config.is_standalone() {
            return;
        }
        if let Some(p) = self.monitor.current_log_path() {
            if p.exists() {
                return;
            }
        }
        let (found_dir, found_log) =
            resolve_client_log_path(&self.config.capswriter_dir, &self.config.log_file);
        if let Some(ref log) = found_log {
            if log.exists() {
                if let Some(ref d) = found_dir {
                    if self.config.capswriter_dir.is_empty() {
                        self.config.capswriter_dir = d.to_string_lossy().to_string();
                        self.save_config();
                    }
                    let hints = detect_client_settings(Some(d));
                    if !hints.hotkey.is_empty() && self.config.hotkey_label.is_empty() {
                        self.hotkey_label = hints.hotkey;
                    }
                }
                self.monitor.set_log_path(found_log);
            }
        }
    }

    fn quit(&mut self) {
        for (_, _, cancel) in self.downloads.values() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.hotkey_hook.stop();
        self.audio_capturer.stop_discard();
        self.asr_worker.stop();
        self.monitor.stop();
        self.tray.remove();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    // ---------- Pointer input (DIP coordinates) ----------

    fn lparam_to_dip(&self, lparam: LPARAM) -> (f32, f32) {
        let px = (lparam.0 & 0xFFFF) as i16 as f32;
        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        let s = self.renderer.dpi_scale();
        (px / s, py / s)
    }

    fn is_inside_surface(&self, x: f32, y: f32) -> bool {
        self.hits.pill.contains(x, y) || self.hits.card.contains(x, y)
    }

    fn is_over_interactive(&self, x: f32, y: f32) -> bool {
        self.hits.pill.contains(x, y)
            || self.hits.copy_btn.contains(x, y)
            || self.hits.close_btn.contains(x, y)
            || self.hits.clear_btn.contains(x, y)
            || self.hits.history_rows.iter().any(|(_, r)| r.contains(x, y))
            || self
                .hits
                .model_buttons
                .iter()
                .any(|(_, r)| r.contains(x, y))
    }

    fn copy_text(&mut self, text: &str, history_idx: Option<usize>) {
        copy_to_clipboard(text);
        self.copied_until = Some(Instant::now() + Duration::from_millis(1500));
        self.copied_history_idx = history_idx;
        self.ensure_animating();
    }

    fn on_mouse_move(&mut self, lparam: LPARAM) {
        if !self.tracking_leave {
            self.tracking_leave = true;
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
        }

        if self.dragging {
            let mut cur = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
            }
            let dx = cur.x - self.drag_start_cursor.x;
            let dy = cur.y - self.drag_start_cursor.y;
            if dx.abs() + dy.abs() > 4 {
                self.drag_moved = true;
            }
            self.win_x = self.drag_start_win.x + dx;
            self.win_y = self.drag_start_win.y + dy;
            self.present();
            return;
        }

        let (x, y) = self.lparam_to_dip(lparam);
        self.hover_x = x;
        self.hover_y = y;

        let inside = self.is_inside_surface(x, y);
        if inside != self.hovering_surface {
            self.hovering_surface = inside;
            self.ensure_animating();
        }
        self.present();
    }

    fn on_mouse_leave(&mut self) {
        self.tracking_leave = false;
        self.hover_x = -1.0;
        self.hover_y = -1.0;
        if self.hovering_surface {
            self.hovering_surface = false;
            self.ensure_animating();
        }
        self.present();
    }

    fn on_lbutton_down(&mut self, lparam: LPARAM) {
        let (x, y) = self.lparam_to_dip(lparam);

        if self.hits.close_btn.contains(x, y) {
            self.dismiss_card();
            return;
        }
        if self.hits.copy_btn.contains(x, y) && !self.result_text.is_empty() {
            let txt = self.result_text.clone();
            self.copy_text(&txt, None);
            return;
        }
        if self.hits.clear_btn.contains(x, y) && self.history_open {
            self.history.clear();
            self.history_scroll = 0;
            if self.config.persist_history {
                let _ = std::fs::remove_file(&self.history_path);
            }
            self.present();
            return;
        }
        if self.models_open {
            let hit_action = self
                .hits
                .model_buttons
                .iter()
                .find(|(_, r)| r.contains(x, y))
                .map(|(a, _)| a.clone());
            if let Some(action) = hit_action {
                match action {
                    ModelBtnAction::Download(id) => self.start_model_download(id),
                    ModelBtnAction::CancelDownload(id) => {
                        if let Some((_, label, flag)) = self.downloads.get_mut(&id) {
                            flag.store(true, Ordering::SeqCst);
                            *label = "正在取消...".into();
                        }
                        self.refresh_models_cache();
                        self.present();
                    }
                    ModelBtnAction::Import(id) => {
                        if let Some(src_dir) = pick_folder_dialog(
                            self.hwnd,
                            w!("选择本地模型目录（支持直接选已有 models 文件夹）"),
                        ) {
                            match import_local_model(&self.models_dir, &id, &src_dir) {
                                Ok(msg) => {
                                    self.refresh_models_cache();
                                    if self.loaded_model_id.is_none()
                                        && self.loading_model_id.is_none()
                                    {
                                        self.activate_model(&id);
                                    } else {
                                        self.on_notice(msg, 2.4);
                                    }
                                }
                                Err(err) => self.on_warning(err, 3.2),
                            }
                        }
                    }
                    ModelBtnAction::Activate(id) => self.activate_model(&id),
                    ModelBtnAction::Unload(_) => self.asr_worker.unload_model(),
                    ModelBtnAction::Delete(id) => {
                        let confirmed = self
                            .confirm_delete
                            .as_ref()
                            .map(|(cid, _)| cid == &id)
                            .unwrap_or(false);
                        if confirmed {
                            self.confirm_delete = None;
                            self.asr_worker.delete_model(id, self.models_dir.clone());
                        } else {
                            self.confirm_delete =
                                Some((id, Instant::now() + Duration::from_secs(3)));
                            self.ensure_animating();
                        }
                    }
                    ModelBtnAction::CycleMirror => {
                        self.config.model_mirror =
                            next_mirror(&self.config.model_mirror).to_string();
                        self.save_config();
                        self.present();
                    }
                }
                return;
            }
        }

        for &(idx, rect) in &self.hits.history_rows {
            if rect.contains(x, y) {
                if let Some(item) = self.history.get(idx) {
                    let txt = item.text.clone();
                    self.copy_text(&txt, Some(idx));
                }
                return;
            }
        }
        if self.hits.pill.contains(x, y) {
            self.dragging = true;
            self.drag_moved = false;
            let mut cur = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur);
                SetCapture(self.hwnd);
            }
            self.drag_start_cursor = cur;
            self.drag_start_win = POINT {
                x: self.win_x,
                y: self.win_y,
            };
        }
    }

    fn on_lbutton_up(&mut self) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        unsafe {
            let _ = ReleaseCapture();
        }

        if self.drag_moved {
            self.finalize_drag_position();
            return;
        }

        if self.models_open {
            self.toggle_models();
            return;
        }

        if self.config.is_standalone()
            && self.state == IslandState::Idle
            && !self.history_open
            && self.loaded_model_id.is_none()
            && self.loading_model_id.is_none()
        {
            self.toggle_models();
            return;
        }

        if !self.config.is_standalone()
            && self.config.enable_udp_control
            && matches!(self.state, IslandState::Idle | IslandState::Recording)
            && !self.history_open
        {
            let cmd = if self.state == IslandState::Recording {
                "STOP"
            } else {
                "START"
            };
            self.monitor.send_udp_control(cmd);
        } else {
            self.toggle_history();
        }
    }

    fn on_lbutton_dblclk(&mut self, lparam: LPARAM) {
        let (x, y) = self.lparam_to_dip(lparam);
        if self.hits.pill.contains(x, y) {
            self.config.position_mode = "top_center".into();
            self.config.custom_x = None;
            self.config.custom_y = None;
            self.apply_position_from_config();
            self.save_config();
        }
    }

    fn on_mouse_wheel(&mut self, wparam: WPARAM) {
        let delta = ((wparam.0 >> 16) as u16) as i16;
        if self.history_open {
            let max_scroll = self.history.len().saturating_sub(MAX_VISIBLE_HISTORY);
            if delta > 0 {
                self.history_scroll = self.history_scroll.saturating_sub(1);
            } else {
                self.history_scroll = (self.history_scroll + 1).min(max_scroll);
            }
            self.present();
        } else if self.state == IslandState::Result && self.result_max_scroll > 0.0 {
            let step = 38.0;
            if delta > 0 {
                self.result_scroll = (self.result_scroll - step).max(0.0);
            } else {
                self.result_scroll = (self.result_scroll + step).min(self.result_max_scroll);
            }
            if self.config.result_duration_sec > 0.0 {
                self.result_remaining_sec = self.config.result_duration_sec;
            }
            self.present();
        }
    }

    fn finalize_drag_position(&mut self) {
        let scale = self.renderer.dpi_scale();
        let (_, phys_h) = self.renderer.phys_size();
        let edge_px = (PILL_EDGE_PAD * scale).round() as i32;

        let pill_screen_cx = self.win_x + (self.hits.pill.cx() * scale).round() as i32;
        let pill_screen_top = self.win_y + (self.hits.pill.y * scale).round() as i32;

        // Detect whichever monitor the user dragged the pill onto
        let drop_mon = unsafe {
            MonitorFromPoint(
                POINT {
                    x: pill_screen_cx,
                    y: pill_screen_top,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        };
        self.current_monitor = drop_mon;
        let work = self.work_area_for(drop_mon);
        let center_x = work.left + (work.right - work.left) / 2;

        // Magnetic snap to top-center Dynamic Island zone of the dropped monitor
        if (pill_screen_cx - center_x).abs() < (44.0 * scale) as i32
            && (pill_screen_top - work.top).abs() < (48.0 * scale) as i32
        {
            self.config.position_mode = "top_center".into();
            self.config.custom_x = None;
            self.config.custom_y = None;
            self.apply_position_from_config();
            self.save_config();
            return;
        }

        let work_h = (work.bottom - work.top) as f32;
        let want_upward = (pill_screen_top - work.top) as f32 > work_h * 0.62;
        if want_upward != self.expand_upward {
            self.expand_upward = want_upward;
            if want_upward {
                let pill_h_px = (self.cur_pill_h * scale).round() as i32;
                self.win_y = pill_screen_top + pill_h_px + edge_px - phys_h;
            } else {
                self.win_y = pill_screen_top - edge_px;
            }
        }

        self.config.position_mode = "custom".into();
        self.config.custom_x = Some(pill_screen_cx);
        self.config.custom_y = Some(pill_screen_top);
        self.save_config();
        self.present();
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut IslandApp;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;

    if msg == app.taskbar_created_msg && app.taskbar_created_msg != 0 {
        app.tray.add();
        app.on_display_or_driver_reset();
        return LRESULT(0);
    }

    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_APP_EVENT => {
            app.drain_app_events();
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_ANIM => app.on_tick(),
                TIMER_REDISCOVER => app.try_rediscover(),
                TIMER_ENV_CHECK => app.refresh_environment(),
                TIMER_DEMO_STEP1 => {
                    let _ = KillTimer(hwnd, TIMER_DEMO_STEP1);
                    if app.demo_active {
                        app.on_transcribing_started();
                        SetTimer(hwnd, TIMER_DEMO_STEP2, 850, None);
                    }
                }
                TIMER_DEMO_STEP2 => {
                    let _ = KillTimer(hwnd, TIMER_DEMO_STEP2);
                    if app.demo_active {
                        app.demo_active = false;
                        let msg = format!(
                            "CapsWriter-Island 已就绪，按 {} 说话即可查看实时状态与识别结果。",
                            app.hotkey_label
                        );
                        app.on_result_received(msg, 0.14, false);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let sub = (lparam.0 & 0xFFFF) as u32;
            if sub == WM_LBUTTONUP {
                app.toggle_history();
            } else if sub == WM_RBUTTONUP {
                app.show_menu_at_cursor();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            app.on_mouse_move(lparam);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            app.on_mouse_leave();
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let cursor = if app.is_over_interactive(app.hover_x, app.hover_y) {
                    app.cursor_hand
                } else {
                    app.cursor_arrow
                };
                SetCursor(cursor);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            app.on_lbutton_down(lparam);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            app.on_lbutton_up();
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            app.on_lbutton_dblclk(lparam);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = app.lparam_to_dip(lparam);
            if app.is_inside_surface(x, y) {
                app.show_menu_at_cursor();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            app.on_mouse_wheel(wparam);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as f32;
            if new_dpi >= 96.0 {
                let _ = app.renderer.set_dpi(new_dpi);
                app.apply_position_from_config();
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DWMCOMPOSITIONCHANGED | WM_POWERBROADCAST => {
            app.on_display_or_driver_reset();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            app.apply_position_from_config();
            LRESULT(0)
        }
        WM_CLOSE => {
            app.quit();
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------- Win32 OS utilities ----------

fn clamp_custom_anchor(cx: i32, top: i32, work: RECT, pill_h_px: i32) -> (i32, i32) {
    let min_x = work.left + 60;
    let max_x = (work.right - 60).max(min_x);
    let min_y = work.top + 4;
    let max_y = (work.bottom - pill_h_px.max(24) - 4).max(min_y);
    (cx.clamp(min_x, max_x), top.clamp(min_y, max_y))
}

fn primary_monitor_handle() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

fn monitor_info_rect(hmon: HMONITOR) -> (RECT, RECT) {
    unsafe {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return (mi.rcWork, mi.rcMonitor);
        }
    }
    let fallback = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    (fallback, fallback)
}

fn monitor_dpi(hmon: HMONITOR) -> f32 {
    unsafe {
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() && dpi_x >= 96
        {
            return dpi_x as f32;
        }
    }
    96.0
}

fn is_shell_or_self_window(hwnd: HWND, own_hwnd: HWND) -> bool {
    if hwnd.0.is_null() || hwnd == own_hwnd {
        return true;
    }
    unsafe {
        if hwnd == GetDesktopWindow() || hwnd == GetShellWindow() || !IsWindowVisible(hwnd).as_bool()
        {
            return true;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf) as usize;
        let cls = String::from_utf16_lossy(&buf[..len]);
        matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "CapsWriterIslandMenuClass"
                | "CapsWriterIslandWindowClass"
        )
    }
}

fn active_monitor_handle(own_hwnd: HWND) -> HMONITOR {
    unsafe {
        let fg = GetForegroundWindow();
        if !is_shell_or_self_window(fg, own_hwnd) {
            return MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        }
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            return MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        }
        primary_monitor_handle()
    }
}

fn is_fullscreen_on_monitor(own_hwnd: HWND, target_mon: HMONITOR) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if is_shell_or_self_window(fg, own_hwnd) {
            return false;
        }
        let fg_mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if fg_mon != target_mon {
            return false;
        }
        let mut fg_rc = RECT::default();
        if GetWindowRect(fg, &mut fg_rc).is_err() {
            return false;
        }
        let (_, mon_rc) = monitor_info_rect(fg_mon);
        fg_rc.left <= mon_rc.left + 2
            && fg_rc.top <= mon_rc.top + 2
            && fg_rc.right >= mon_rc.right - 2
            && fg_rc.bottom >= mon_rc.bottom - 2
    }
}

fn current_hms() -> String {
    unsafe {
        let st = GetLocalTime();
        format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
    }
}

fn trim_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

fn load_history(path: &Path, limit: usize) -> Vec<HistoryItem> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let clean = content.trim_start_matches('\u{feff}');
    let mut items: Vec<HistoryItem> = serde_json::from_str(clean).unwrap_or_default();
    let cap = limit.max(1);
    if items.len() > cap {
        items.truncate(cap);
    }
    items
}

fn save_history(path: &Path, items: &mut Vec<HistoryItem>, limit: usize, max_mb: f32) {
    let cap = limit.max(1);
    if items.len() > cap {
        items.truncate(cap);
    }
    let max_bytes = (max_mb.clamp(0.1, 512.0) as f64 * 1024.0 * 1024.0) as usize;

    let serialize = |slice: &[HistoryItem]| -> Option<String> {
        if slice.len() <= 2000 {
            serde_json::to_string_pretty(slice).ok()
        } else {
            serde_json::to_string(slice).ok()
        }
    };

    let Some(mut json) = serialize(items) else {
        return;
    };

    if json.len() > max_bytes && items.len() > 1 {
        let mut lo = 1usize;
        let mut hi = items.len();
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if let Some(candidate) = serialize(&items[..mid]) {
                if candidate.len() <= max_bytes {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            } else {
                hi = mid - 1;
            }
        }
        items.truncate(lo);
        if let Some(trimmed) = serialize(items) {
            json = trimmed;
        }
    }
    json.push('\n');

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, &json);
            let _ = std::fs::remove_file(&tmp);
        }
    } else {
        let _ = std::fs::write(path, &json);
    }
}

fn copy_to_clipboard(text: &str) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                // CF_UNICODETEXT = 13
                let _ = SetClipboardData(13, windows::Win32::Foundation::HANDLE(hmem.0));
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, AUTOSTART_SUBKEY, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(hkey, AUTOSTART_VALUE, None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_autostart(enabled: bool) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let cmd = format!("\"{}\"", exe.display());
    let mut wide: Vec<u16> = cmd.encode_utf16().collect();
    wide.push(0);
    let raw_bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            AUTOSTART_SUBKEY,
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let ok = if enabled {
            RegSetValueExW(hkey, AUTOSTART_VALUE, 0, REG_SZ, Some(raw_bytes)).is_ok()
        } else {
            let _ = RegDeleteValueW(hkey, AUTOSTART_VALUE);
            true
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

fn pick_folder_dialog(owner: HWND, title: PCWSTR) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let mut opts = dialog.GetOptions().ok()?;
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
        dialog.SetOptions(opts).ok()?;
        dialog.SetTitle(title).ok()?;
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        path_str.map(PathBuf::from)
    }
}

/// Offline Direct2D visual snapshot helper (`--snapshot <dir>`) for visual QC.
pub fn render_qc_snapshots(out_dir: &Path) -> windows::core::Result<()> {
    let mut renderer = D2DRenderer::new(144.0)?; // 150% HiDPI crisp test
    let dark = get_theme("dark");
    let light = get_theme("light");
    let history = vec![
        HistoryItem {
            text: "下午三点开同步会，记得把最新的接口文档发到群里。".into(),
            timestamp: "14:22:10".into(),
            latency: 0.14,
            refined: false,
        },
        HistoryItem {
            text: "右键悬浮窗可以直接打开热词文件，也可以快速重启客户端。".into(),
            timestamp: "14:19:45".into(),
            latency: 0.12,
            refined: false,
        },
        HistoryItem {
            text: "帮我查一下下周去上海的高铁票，尽量选上午十点左右的。".into(),
            timestamp: "14:15:18".into(),
            latency: 0.15,
            refined: false,
        },
        HistoryItem {
            text: "这一版把历史记录自动存到本地了，重开软件也不用怕丢。".into(),
            timestamp: "14:08:32".into(),
            latency: 0.13,
            refined: false,
        },
        HistoryItem {
            text: "外接双屏的时候悬浮窗会跟着当前活动窗口自动切换显示器。".into(),
            timestamp: "13:54:09".into(),
            latency: 0.16,
            refined: false,
        },
        HistoryItem {
            text: "全屏看视频或演示文稿的时候，待机胶囊会自动临时藏起来。".into(),
            timestamp: "13:41:27".into(),
            latency: 0.11,
            refined: false,
        },
        HistoryItem {
            text: "如果一口气说了两三百字，鼠标移到气泡上滚轮就能看全文。".into(),
            timestamp: "13:26:50".into(),
            latency: 0.18,
            refined: false,
        },
        HistoryItem {
            text: "提醒一下，明天上午十点前需要把周报和进度表整理完。".into(),
            timestamp: "11:48:15".into(),
            latency: 0.14,
            refined: false,
        },
        HistoryItem {
            text: "给桌面的快捷方式加上 --toggle 参数，双击就能一键开关。".into(),
            timestamp: "10:12:04".into(),
            latency: 0.12,
            refined: false,
        },
    ];

    // 1. Recording pill
    let snap_rec = RenderSnapshot {
        theme: dark,
        state: IslandState::Recording,
        log_connected: true,
        hotkey_label: "Caps",
        warning_text: "",
        busy_text: "",
        notice_text: "",
        result_text: "",
        result_latency: 0.0,
        result_refined: false,
        result_duration_sec: 5.0,
        result_remaining_sec: 5.0,
        result_scroll: 0.0,
        result_max_scroll: 0.0,
        history: &history,
        history_open: false,
        history_scroll: 0,
        models_open: false,
        model_rows: &[],
        model_mirror_label: "国内加速镜像",
        model_total_disk: "2.27 GB",
        confirm_delete_id: None,
        cur_pill_w: 222.0,
        cur_pill_h: 40.0,
        cur_opacity: 1.0,
        cur_card_prog: 0.0,
        cur_card_w: 360.0,
        cur_card_h: 100.0,
        expand_upward: false,
        pulse_phase: 1.2,
        spin_angle: 0.0,
        rec_elapsed_sec: 12,
        dots_phase: 2,
        bars: [0.22, 0.45, 0.72, 0.94, 0.68, 0.88, 0.62, 0.38, 0.24],
        hover_x: -1.0,
        hover_y: -1.0,
        hovering_surface: false,
        copied_active: false,
        copied_history_idx: None,
    };
    renderer.render_to_surface(&snap_rec);
    renderer.save_preview_bmp(&out_dir.join("rust_01_recording.bmp"), 248, 250, 252, 82.0);

    // 0a. Idle pill
    let idle_label = format_idle_label("Caps", history.len());
    let idle_w = (renderer.measure_pill_text(&idle_label) + 34.0).clamp(86.0, 176.0);
    let snap_idle = RenderSnapshot {
        state: IslandState::Idle,
        cur_pill_w: idle_w,
        cur_pill_h: 28.0,
        ..snap_rec
    };
    renderer.render_to_surface(&snap_idle);
    renderer.save_preview_bmp(&out_dir.join("rust_00_idle.bmp"), 248, 250, 252, 70.0);

    // 0b. Transcribing pill
    let snap_trans = RenderSnapshot {
        state: IslandState::Transcribing,
        cur_pill_w: 132.0,
        cur_pill_h: 36.0,
        spin_angle: 220.0,
        dots_phase: 1,
        ..snap_rec
    };
    renderer.render_to_surface(&snap_trans);
    renderer.save_preview_bmp(&out_dir.join("rust_00_transcribing.bmp"), 248, 250, 252, 76.0);

    // 2. Result Dark
    let res_text = "下午三点开同步会，记得把最新的接口文档发到群里，顺便确认一下上线时间。";
    let cw = (renderer.measure_body_single_line(res_text) + 48.0).clamp(276.0, 420.0);
    let bh = renderer
        .measure_body_wrapped_height(res_text, cw - 36.0)
        .clamp(24.0, 142.0);
    let ch = 16.0 + bh + 44.0;
    let pw = (renderer.measure_pill_text("识别完成 · 0.14s") + 46.0).clamp(136.0, 230.0);
    let snap_res = RenderSnapshot {
        state: IslandState::Result,
        result_text: res_text,
        result_latency: 0.14,
        result_remaining_sec: 3.5,
        cur_pill_w: pw,
        cur_pill_h: 34.0,
        cur_card_prog: 1.0,
        cur_card_w: cw,
        cur_card_h: ch,
        ..snap_rec
    };
    renderer.render_to_surface(&snap_res);
    renderer.save_preview_bmp(&out_dir.join("rust_02_result_dark.bmp"), 248, 250, 252, 195.0);

    // 3. History Drawer Dark (9 items -> 7 visible + vertical scrollbar)
    let snap_hist = RenderSnapshot {
        state: IslandState::Idle,
        history_open: true,
        cur_pill_w: 138.0,
        cur_pill_h: 34.0,
        cur_card_prog: 1.0,
        cur_card_w: 396.0,
        cur_card_h: (44.0 + MAX_VISIBLE_HISTORY as f32 * 40.0).min(344.0),
        copied_active: true,
        copied_history_idx: Some(1),
        ..snap_rec
    };
    renderer.render_to_surface(&snap_hist);
    renderer.save_preview_bmp(&out_dir.join("rust_03_history_dark.bmp"), 248, 250, 252, 404.0);

    // 4. Light theme Result on dark backdrop
    let snap_light = RenderSnapshot {
        theme: light,
        ..snap_res
    };
    renderer.render_to_surface(&snap_light);
    renderer.save_preview_bmp(&out_dir.join("rust_04_result_light.bmp"), 19, 24, 35, 195.0);

    // 5. Long scrollable text result card (Dark)
    let long_text = "这是一段用于展示长文本滚动效果的语音识别示例。平时写方案、记会议纪要或者口述一段较长的说明时，单次输出很容易超过两三百字。以前结果卡片最多只能展示五六行，后面的文字会被截断；现在把鼠标移到结果气泡上会自动暂停倒计时，直接滚动滚轮就能通读全文，右侧也会出现细长的进度条提示当前阅读位置。确认内容没有错字后，点一下右下角的复制按钮即可直接粘贴使用，长段文本也会同步保存在本地识别历史中，重开软件也能随时翻出来复用。";
    let lcw = 420.0f32;
    let full_h = renderer.measure_body_wrapped_height(long_text, lcw - 46.0);
    let max_scroll = (full_h - (RESULT_BODY_MAX_H + 6.0) + 6.0).max(0.0);
    let snap_long = RenderSnapshot {
        state: IslandState::Result,
        result_text: long_text,
        result_latency: 0.21,
        result_remaining_sec: 4.2,
        result_scroll: max_scroll * 0.35,
        result_max_scroll: max_scroll,
        cur_pill_w: pw,
        cur_pill_h: 34.0,
        cur_card_prog: 1.0,
        cur_card_w: lcw,
        cur_card_h: 16.0 + RESULT_BODY_MAX_H + 44.0,
        ..snap_rec
    };
    renderer.render_to_surface(&snap_long);
    renderer.save_preview_bmp(&out_dir.join("rust_05_long_scroll.bmp"), 248, 250, 252, 276.0);

    // 6. Models Manager Drawer (Dark & Light) showing active, downloading, installed, and Phase-2 rows
    let sample_models = vec![
        ModelRowState {
            id: "qwen3-asr-1.7b-q5".into(),
            name: "Qwen3-ASR 1.7B (Q5_K)".into(),
            tag: "GPU 旗舰 · 精度最高".into(),
            approx_mb: 1861,
            engine_ready: true,
            installed: true,
            disk_bytes: 1_952_000_000,
            is_active: true,
            is_loading: false,
            download_progress: None,
            download_label: String::new(),
        },
        ModelRowState {
            id: "qwen3-asr-1.7b-q4".into(),
            name: "Qwen3-ASR 1.7B (Q4_K)".into(),
            tag: "GPU 推荐 · 省显存".into(),
            approx_mb: 1345,
            engine_ready: true,
            installed: false,
            disk_bytes: 0,
            is_active: false,
            is_loading: false,
            download_progress: Some(0.64),
            download_label: "64% · 14.8 MB/s".into(),
        },
        ModelRowState {
            id: "sensevoice-small".into(),
            name: "SenseVoice-Small".into(),
            tag: "CPU / GPU 极速轻量".into(),
            approx_mb: 414,
            engine_ready: true,
            installed: true,
            disk_bytes: 434_000_000,
            is_active: false,
            is_loading: false,
            download_progress: None,
            download_label: String::new(),
        },
        ModelRowState {
            id: "fun-asr-nano".into(),
            name: "Fun-ASR-Nano".into(),
            tag: "GPU 均衡 · 高准确率".into(),
            approx_mb: 796,
            engine_ready: true,
            installed: false,
            disk_bytes: 0,
            is_active: false,
            is_loading: false,
            download_progress: None,
            download_label: String::new(),
        },
        ModelRowState {
            id: "paraformer".into(),
            name: "Paraformer + 标点".into(),
            tag: "纯 CPU 零显存 · 自带标点".into(),
            approx_mb: 488,
            engine_ready: true,
            installed: false,
            disk_bytes: 0,
            is_active: false,
            is_loading: false,
            download_progress: None,
            download_label: String::new(),
        },
    ];
    let models_card_h = 38.0 + 12.0 + sample_models.len() as f32 * MODEL_ROW_H + 36.0;
    let snap_models_dark = RenderSnapshot {
        state: IslandState::Idle,
        models_open: true,
        model_rows: &sample_models,
        model_mirror_label: "国内加速镜像",
        model_total_disk: "2.22 GB",
        confirm_delete_id: Some("sensevoice-small"),
        cur_pill_w: 118.0,
        cur_pill_h: 34.0,
        cur_card_prog: 1.0,
        cur_card_w: MODELS_CARD_W,
        cur_card_h: models_card_h,
        ..snap_rec
    };
    renderer.render_to_surface(&snap_models_dark);
    renderer.save_preview_bmp(&out_dir.join("rust_06_models_dark.bmp"), 248, 250, 252, 462.0);

    let snap_models_light = RenderSnapshot {
        theme: light,
        confirm_delete_id: None,
        ..snap_models_dark
    };
    renderer.render_to_surface(&snap_models_light);
    renderer.save_preview_bmp(&out_dir.join("rust_07_models_light.bmp"), 19, 24, 35, 462.0);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_persistence_respects_count_and_size_caps() {
        let dir = std::env::temp_dir().join(format!(
            "cw_island_hist_test_{}",
            std::process::id()
        ));
        let path = dir.join("history.json");
        let _ = std::fs::remove_dir_all(&dir);

        // 1. Basic round-trip & count limit
        let mut items: Vec<HistoryItem> = (0..12)
            .map(|i| HistoryItem {
                text: format!("条目 {i}：测试本地识别历史持久化"),
                timestamp: format!("10:00:{i:02}"),
                latency: 0.15,
                refined: i == 0,
            })
            .collect();
        save_history(&path, &mut items, 10, 5.0);
        assert_eq!(items.len(), 10);

        let loaded = load_history(&path, 10);
        assert_eq!(loaded.len(), 10);
        assert_eq!(loaded[0].text, "条目 0：测试本地识别历史持久化");
        assert!(loaded[0].refined);
        assert!(!loaded[1].refined);

        // 2. Hard byte-size cap (0.1 MB = 104,857 bytes) trims oldest items cleanly
        let big_payload = "测".repeat(8_000); // ~24 KB UTF-8 per entry
        let mut big_items: Vec<HistoryItem> = (0..20)
            .map(|i| HistoryItem {
                text: format!("{i}:{big_payload}"),
                timestamp: "12:00:00".into(),
                latency: 0.2,
                refined: false,
            })
            .collect();
        save_history(&path, &mut big_items, 500, 0.1);
        let file_size = std::fs::metadata(&path).unwrap().len() as usize;
        assert!(file_size <= 105_000, "file_size={file_size}");
        assert!(big_items.len() >= 1 && big_items.len() < 10);
        assert!(big_items[0].text.starts_with("0:"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renderer_recovers_after_target_recreation_and_clamps_custom_anchor() {
        let mut renderer = D2DRenderer::new(120.0).expect("init D2DRenderer");
        renderer
            .recreate_render_target()
            .expect("recreate Direct2D render target");

        let dark = get_theme("dark");
        let snap = RenderSnapshot {
            theme: dark,
            state: IslandState::Idle,
            log_connected: true,
            hotkey_label: "Caps",
            warning_text: "",
            busy_text: "",
            notice_text: "",
            result_text: "",
            result_latency: 0.0,
            result_refined: false,
            result_duration_sec: 5.0,
            result_remaining_sec: 0.0,
            result_scroll: 0.0,
            result_max_scroll: 0.0,
            history: &[],
            history_open: false,
            history_scroll: 0,
            models_open: false,
            model_rows: &[],
            model_mirror_label: "国内加速镜像",
            model_total_disk: "0 MB",
            confirm_delete_id: None,
            cur_pill_w: 112.0,
            cur_pill_h: 28.0,
            cur_opacity: 0.8,
            cur_card_prog: 0.0,
            cur_card_w: 320.0,
            cur_card_h: 100.0,
            expand_upward: false,
            pulse_phase: 0.0,
            spin_angle: 0.0,
            rec_elapsed_sec: 0,
            dots_phase: 0,
            bars: [0.14; BAR_COUNT],
            hover_x: -1.0,
            hover_y: -1.0,
            hovering_surface: false,
            copied_active: false,
            copied_history_idx: None,
        };
        let hits = renderer.render_to_surface(&snap);
        assert!(!hits.pill.is_empty());

        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(clamp_custom_anchor(-500, -100, work, 35), (60, 4));
        assert_eq!(clamp_custom_anchor(3000, 1500, work, 35), (1860, 1001));
        assert_eq!(clamp_custom_anchor(960, 40, work, 35), (960, 40));
    }
}
