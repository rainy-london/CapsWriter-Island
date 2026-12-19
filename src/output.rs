//! Native Windows text output: direct Unicode SendInput (clipboard-free)
//! and optional Ctrl+V clipboard paste with original clipboard restoration.

use std::path::Path;
use std::thread;
use std::time::Duration;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    VIRTUAL_KEY, VK_CONTROL, VK_RETURN, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const CF_UNICODETEXT: u32 = 13;

/// Strip trailing punctuation characters from short utterances.
pub fn strip_trailing_punc(text: &str, trash_punc: &str, thresh: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || trash_punc.is_empty() || thresh == 0 {
        return trimmed.to_string();
    }
    let char_count = trimmed.chars().count();
    if char_count <= thresh {
        let stripped = trimmed.trim_end_matches(|c: char| trash_punc.contains(c));
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    trimmed.to_string()
}

/// Insert recognized text into the currently focused Windows application.
/// Uses direct Unicode `SendInput` by default, or clipboard Ctrl+V (with restore)
/// when `paste_mode` is true or the foreground app matches `paste_apps`.
pub fn output_text(text: &str, paste_mode: bool, paste_apps: &[String]) {
    if text.is_empty() {
        return;
    }
    let use_paste = paste_mode || foreground_matches(paste_apps);
    if use_paste {
        paste_with_clipboard_restore(text);
    } else {
        send_unicode_text(text);
    }
}

fn foreground_matches(paste_apps: &[String]) -> bool {
    if paste_apps.is_empty() {
        return false;
    }
    let Some(proc_name) = foreground_process_name() else {
        return false;
    };
    let low = proc_name.to_ascii_lowercase();
    paste_apps
        .iter()
        .any(|app| app.trim().to_ascii_lowercase() == low)
}

pub fn foreground_process_name() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let path_str = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&path_str)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }
}

fn send_unicode_text(text: &str) {
    let mut inputs: Vec<INPUT> = Vec::with_capacity(text.len() * 2);
    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            inputs.push(vk_input(VK_RETURN, false));
            inputs.push(vk_input(VK_RETURN, true));
            continue;
        }
        let mut units = [0u16; 2];
        let encoded = ch.encode_utf16(&mut units);
        for &u in encoded.iter() {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: u,
                        dwFlags: KEYEVENTF_UNICODE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: u,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
    }

    // Send in manageable batches so target apps process long paragraphs smoothly
    for chunk in inputs.chunks(64) {
        unsafe {
            let _ = SendInput(chunk, std::mem::size_of::<INPUT>() as i32);
        }
        if inputs.len() > 64 {
            thread::sleep(Duration::from_millis(2));
        }
    }
}

fn vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn paste_with_clipboard_restore(text: &str) {
    let saved = read_clipboard_text();
    write_clipboard_text(text);
    thread::sleep(Duration::from_millis(18));

    let inputs = [
        vk_input(VK_CONTROL, false),
        vk_input(VK_V, false),
        vk_input(VK_V, true),
        vk_input(VK_CONTROL, true),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }

    if let Some(prev) = saved {
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            write_clipboard_text(&prev);
        });
    }
}

pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return None;
        }
        if OpenClipboard(None).is_err() {
            return None;
        }
        let mut out = None;
        if let Ok(hdata) = GetClipboardData(CF_UNICODETEXT) {
            let hmem = windows::Win32::Foundation::HGLOBAL(hdata.0);
            let ptr = GlobalLock(hmem) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 2_000_000 {
                    len += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(
                    ptr, len,
                )));
                let _ = GlobalUnlock(hmem);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

pub fn write_clipboard_text(text: &str) {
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
                let _ = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0));
            }
        }
        let _ = CloseClipboard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_trailing_punc_only_strips_short_phrases() {
        assert_eq!(strip_trailing_punc("好的。", "，。,.", 8), "好的");
        assert_eq!(
            strip_trailing_punc("这是一句超过八个字的完整长句子。", "，。,.", 8),
            "这是一句超过八个字的完整长句子。"
        );
    }
}
