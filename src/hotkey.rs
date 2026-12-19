//! Native Windows low-level keyboard & mouse global hotkey hook
//! supporting Hold-to-Talk (with short-tap pass-through) and Toggle modes.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
    WM_XBUTTONUP,
};

const INJECTED_EXTRA_INFO: usize = 0x4357_4953; // "CWIS"
const SHORT_TAP_THRESHOLD_MS: u64 = 280;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    Start,
    Stop,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetKey {
    Keyboard(u32),
    MouseX(u16), // 1 = XBUTTON1 (X1), 2 = XBUTTON2 (X2)
}

#[derive(Debug, Clone, Copy)]
struct HookConfig {
    target: TargetKey,
    hold_mode: bool,
    suppress: bool,
    enabled: bool,
}

struct HookRuntime {
    config: HookConfig,
    pressed: bool,
    recording: bool,
    press_time: Instant,
    callback: Option<Arc<dyn Fn(HotkeyEvent) + Send + Sync + 'static>>,
}

static HOOK_STATE: OnceLock<Mutex<HookRuntime>> = OnceLock::new();

fn state_lock() -> &'static Mutex<HookRuntime> {
    HOOK_STATE.get_or_init(|| {
        Mutex::new(HookRuntime {
            config: HookConfig {
                target: TargetKey::Keyboard(0x14), // VK_CAPITAL
                hold_mode: true,
                suppress: true,
                enabled: false,
            },
            pressed: false,
            recording: false,
            press_time: Instant::now(),
            callback: None,
        })
    })
}

pub struct GlobalHotkey {
    thread_id: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl GlobalHotkey {
    pub fn start<F>(key_name: &str, hold_mode: bool, suppress: bool, enabled: bool, on_event: F) -> Self
    where
        F: Fn(HotkeyEvent) + Send + Sync + 'static,
    {
        {
            let mut st = state_lock().lock().unwrap();
            st.config = HookConfig {
                target: parse_key_name(key_name),
                hold_mode,
                suppress,
                enabled,
            };
            st.pressed = false;
            st.recording = false;
            st.callback = Some(Arc::new(on_event));
        }

        let thread_id = Arc::new(AtomicU32::new(0));
        let running = Arc::new(AtomicBool::new(true));
        let tid_clone = Arc::clone(&thread_id);
        let run_clone = Arc::clone(&running);

        let handle = thread::Builder::new()
            .name("global-hotkey-hook".into())
            .spawn(move || {
                unsafe {
                    tid_clone.store(GetCurrentThreadId(), Ordering::SeqCst);
                    let hmod: HINSTANCE = GetModuleHandleW(None)
                        .map(|h| h.into())
                        .unwrap_or_default();
                    let kb_hook = SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(keyboard_hook_proc),
                        hmod,
                        0,
                    )
                    .ok();
                    let ms_hook = SetWindowsHookExW(
                        WH_MOUSE_LL,
                        Some(mouse_hook_proc),
                        hmod,
                        0,
                    )
                    .ok();

                    let mut msg = MSG::default();
                    while run_clone.load(Ordering::Relaxed)
                        && GetMessageW(&mut msg, None, 0, 0).as_bool()
                    {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    if let Some(h) = kb_hook {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    if let Some(h) = ms_hook {
                        let _ = UnhookWindowsHookEx(h);
                    }
                }
            })
            .ok();

        Self {
            thread_id,
            running,
            handle,
        }
    }

    pub fn update(&self, key_name: &str, hold_mode: bool, suppress: bool, enabled: bool) {
        if let Ok(mut st) = state_lock().lock() {
            st.config = HookConfig {
                target: parse_key_name(key_name),
                hold_mode,
                suppress,
                enabled,
            };
            st.pressed = false;
            st.recording = false;
        }
    }

    pub fn force_reset_recording(&self) {
        if let Ok(mut st) = state_lock().lock() {
            st.recording = false;
            st.pressed = false;
        }
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        if let Ok(mut st) = state_lock().lock() {
            st.callback = None;
            st.config.enabled = false;
        }
    }
}

impl Drop for GlobalHotkey {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_trigger_down(is_keyboard: bool) -> (Option<HotkeyEvent>, bool) {
    let Ok(mut st) = state_lock().lock() else {
        return (None, false);
    };
    if !st.config.enabled {
        return (None, false);
    }
    let suppress = st.config.suppress;
    if st.pressed {
        // Auto-repeat while holding down
        return (None, suppress && is_keyboard);
    }
    st.pressed = true;
    st.press_time = Instant::now();

    if st.config.hold_mode {
        st.recording = true;
        (Some(HotkeyEvent::Start), suppress)
    } else {
        // Toggle mode
        if st.recording {
            st.recording = false;
            (Some(HotkeyEvent::Stop), suppress)
        } else {
            st.recording = true;
            (Some(HotkeyEvent::Start), suppress)
        }
    }
}

fn handle_trigger_up(vk_for_replay: Option<u16>) -> (Option<HotkeyEvent>, bool, Option<u16>) {
    let Ok(mut st) = state_lock().lock() else {
        return (None, false, None);
    };
    if !st.config.enabled {
        return (None, false, None);
    }
    let suppress = st.config.suppress;
    if !st.pressed {
        return (None, false, None);
    }
    st.pressed = false;

    if st.config.hold_mode {
        let elapsed = st.press_time.elapsed();
        let was_recording = st.recording;
        st.recording = false;
        if !was_recording {
            return (None, suppress, None);
        }
        if elapsed < Duration::from_millis(SHORT_TAP_THRESHOLD_MS) {
            // Short tap -> cancel recording and pass through original key if suppressed
            let replay = if suppress { vk_for_replay } else { None };
            (Some(HotkeyEvent::Cancel), suppress, replay)
        } else {
            (Some(HotkeyEvent::Stop), suppress, None)
        }
    } else {
        (None, suppress, None)
    }
}

fn emit_event(evt: HotkeyEvent) {
    let cb = state_lock()
        .lock()
        .ok()
        .and_then(|st| st.callback.clone());
    if let Some(f) = cb {
        f(evt);
    }
}

fn replay_short_key(vk: u16) {
    thread::spawn(move || {
        unsafe {
            let inputs = [
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(vk),
                            wScan: 0,
                            dwFlags: Default::default(),
                            time: 0,
                            dwExtraInfo: INJECTED_EXTRA_INFO,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(vk),
                            wScan: 0,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: INJECTED_EXTRA_INFO,
                        },
                    },
                },
            ];
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    });
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let kb = *(lparam.0 as *const KBDLLHOOKSTRUCT);
        if kb.dwExtraInfo != INJECTED_EXTRA_INFO {
            let matches_target = state_lock()
                .lock()
                .map(|st| st.config.enabled && st.config.target == TargetKey::Keyboard(kb.vkCode))
                .unwrap_or(false);

            if matches_target {
                let msg = wparam.0 as u32;
                if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                    let (evt, suppress) = handle_trigger_down(true);
                    if let Some(e) = evt {
                        emit_event(e);
                    }
                    if suppress {
                        return LRESULT(1);
                    }
                } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                    let (evt, suppress, replay) = handle_trigger_up(Some(kb.vkCode as u16));
                    if let Some(e) = evt {
                        emit_event(e);
                    }
                    if let Some(vk) = replay {
                        replay_short_key(vk);
                    }
                    if suppress {
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        if msg == WM_XBUTTONDOWN || msg == WM_XBUTTONUP {
            let ms = *(lparam.0 as *const MSLLHOOKSTRUCT);
            let xbtn = ((ms.mouseData >> 16) & 0xFFFF) as u16;
            let matches_target = state_lock()
                .lock()
                .map(|st| st.config.enabled && st.config.target == TargetKey::MouseX(xbtn))
                .unwrap_or(false);

            if matches_target {
                if msg == WM_XBUTTONDOWN {
                    let (evt, suppress) = handle_trigger_down(false);
                    if let Some(e) = evt {
                        emit_event(e);
                    }
                    if suppress {
                        return LRESULT(1);
                    }
                } else {
                    let (evt, suppress, _) = handle_trigger_up(None);
                    if let Some(e) = evt {
                        emit_event(e);
                    }
                    if suppress {
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn parse_key_name(name: &str) -> TargetKey {
    let key = name.trim().to_ascii_lowercase();
    match key.as_str() {
        "x1" => return TargetKey::MouseX(1),
        "x2" => return TargetKey::MouseX(2),
        _ => {}
    }

    let vk = match key.as_str() {
        "caps_lock" | "capslock" | "caps" => 0x14,
        "scroll_lock" | "scrolllock" => 0x91,
        "num_lock" | "numlock" => 0x90,
        "pause" => 0x13,
        "insert" => 0x2D,
        "space" => 0x20,
        "ctrl_l" | "lctrl" => 0xA2,
        "ctrl_r" | "rctrl" => 0xA3,
        "shift" | "shift_l" | "lshift" => 0xA0,
        "shift_r" | "rshift" => 0xA1,
        "alt_l" | "lalt" => 0xA4,
        "alt_gr" | "alt_r" | "ralt" => 0xA5,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        "f13" => 0x7C,
        "f14" => 0x7D,
        "f15" => 0x7E,
        "f16" => 0x7F,
        "f17" => 0x80,
        "f18" => 0x81,
        "f19" => 0x82,
        "f20" => 0x83,
        "f21" => 0x84,
        "f22" => 0x85,
        "f23" => 0x86,
        "f24" => 0x87,
        _ => 0x14, // fallback to CapsLock
    };
    TargetKey::Keyboard(vk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_name_mapping_covers_common_presets() {
        assert_eq!(parse_key_name("caps_lock"), TargetKey::Keyboard(0x14));
        assert_eq!(parse_key_name("F6"), TargetKey::Keyboard(0x75));
        assert_eq!(parse_key_name("x2"), TargetKey::MouseX(2));
        assert_eq!(parse_key_name("alt_gr"), TargetKey::Keyboard(0xA5));
    }
}
