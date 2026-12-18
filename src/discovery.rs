//! Auto-discovery of CapsWriter-Offline installation directory and config_client.py hints.

use std::fs;
use std::path::{Path, PathBuf};
use windows::core::PWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Debug, Clone, Default)]
pub struct ClientHints {
    pub hotkey: String,
    pub hold_mode: bool,
    pub udp_broadcast: bool,
    pub udp_broadcast_port: u16,
    pub udp_control: bool,
    pub udp_control_port: u16,
}

fn find_process_exe_paths(targets: &[&str]) -> Vec<PathBuf> {
    let mut results = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return results;
        };

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();

                if targets.iter().any(|t| *t == exe_name) {
                    if let Ok(handle) =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID)
                    {
                        let mut buf = [0u16; 1024];
                        let mut size = buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            handle,
                            PROCESS_NAME_WIN32,
                            PWSTR(buf.as_mut_ptr()),
                            &mut size,
                        )
                        .is_ok()
                        {
                            let path =
                                PathBuf::from(String::from_utf16_lossy(&buf[..size as usize]));
                            if !results.contains(&path) {
                                results.push(path);
                            }
                        }
                        let _ = CloseHandle(handle);
                    }
                }

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    results
}

pub fn is_capswriter_running() -> bool {
    !find_process_exe_paths(&["start_client.exe", "start_server.exe"]).is_empty()
}

pub fn is_capswriter_dir(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    path.join("config_client.py").exists()
        || path.join("start_client.exe").exists()
        || path.join("logs").join("client_latest.log").exists()
}

pub fn discover_capswriter_dir(configured_dir: &str) -> Option<PathBuf> {
    if !configured_dir.trim().is_empty() {
        let p = PathBuf::from(configured_dir.trim());
        if is_capswriter_dir(&p) {
            return Some(p);
        }
    }

    for exe in find_process_exe_paths(&["start_client.exe", "start_server.exe"]) {
        if let Some(parent) = exe.parent() {
            if is_capswriter_dir(parent) {
                return Some(parent.to_path_buf());
            }
        }
    }

    let mut candidates = vec![
        PathBuf::from(r"D:\CapsWriter-Offline"),
        PathBuf::from(r"C:\CapsWriter-Offline"),
    ];
    if let Ok(home) = std::env::var("USERPROFILE") {
        let h = PathBuf::from(home);
        candidates.push(h.join("CapsWriter-Offline"));
        candidates.push(h.join("Desktop").join("CapsWriter-Offline"));
    }

    candidates.into_iter().find(|c| is_capswriter_dir(c))
}

pub fn resolve_client_log_path(
    configured_dir: &str,
    configured_log: &str,
) -> (Option<PathBuf>, Option<PathBuf>) {
    if !configured_log.trim().is_empty() {
        let log_path = PathBuf::from(configured_log.trim());
        let cw_dir = log_path
            .parent()
            .and_then(|p| {
                if p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.eq_ignore_ascii_case("logs"))
                    .unwrap_or(false)
                {
                    p.parent().map(|d| d.to_path_buf())
                } else {
                    Some(p.to_path_buf())
                }
            });
        return (cw_dir, Some(log_path));
    }

    if let Some(dir) = discover_capswriter_dir(configured_dir) {
        let log = dir.join("logs").join("client_latest.log");
        return (Some(dir), Some(log));
    }

    (None, None)
}

pub fn detect_client_settings(cw_dir: Option<&Path>) -> ClientHints {
    let mut hints = ClientHints {
        hotkey: String::new(),
        hold_mode: true,
        udp_broadcast: false,
        udp_broadcast_port: 6017,
        udp_control: false,
        udp_control_port: 6018,
    };

    let Some(dir) = cw_dir else {
        return hints;
    };
    let cfg_path = dir.join("config_client.py");
    let Ok(source) = fs::read_to_string(cfg_path) else {
        return hints;
    };

    // Parse shortcuts blocks cleanly
    parse_shortcuts_from_py(&source, &mut hints);

    for raw_line in source.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(val) = parse_py_assign(line, "udp_broadcast") {
            hints.udp_broadcast = val == "True";
        } else if let Some(val) = parse_py_assign(line, "udp_control") {
            hints.udp_control = val == "True";
        } else if let Some(val) = parse_py_assign(line, "udp_control_port") {
            if let Ok(port) = val.parse::<u16>() {
                hints.udp_control_port = port;
            }
        } else if line.contains("127.255.255.255") || line.contains("127.0.0.1") {
            // Optional port hint inside udp_broadcast_targets = [('127.255.255.255', 6017)]
            if let Some((_, rhs)) = line.split_once(',') {
                let digits: String = rhs.chars().take_while(|c| !c.is_alphabetic() && *c != ')').filter(|c| c.is_ascii_digit()).collect();
                if let Ok(port) = digits.parse::<u16>() {
                    if port >= 1024 {
                        hints.udp_broadcast_port = port;
                    }
                }
            }
        }
    }

    hints
}

fn parse_shortcuts_from_py(source: &str, hints: &mut ClientHints) {
    // Scan each {...} dictionary block inside shortcuts = [...]
    let Some(start_idx) = source.find("shortcuts") else {
        return;
    };
    let rest = &source[start_idx..];
    let Some(lb) = rest.find('[') else {
        return;
    };
    let Some(rb) = rest[lb..].find(']') else {
        return;
    };
    let array_body = &rest[lb + 1..lb + rb];

    let mut pos = 0;
    while let Some(open) = array_body[pos..].find('{') {
        let block_start = pos + open + 1;
        let Some(close) = array_body[block_start..].find('}') else {
            break;
        };
        let block = &array_body[block_start..block_start + close];
        pos = block_start + close + 1;

        let mut key = String::new();
        let mut enabled = true;
        let mut hold_mode = true;

        for raw in block.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.contains("'key'") || line.contains("\"key\"") {
                if let Some(v) = extract_quoted_value_after_colon(line) {
                    key = v;
                }
            } else if line.contains("'enabled'") || line.contains("\"enabled\"") {
                if let Some((_, rhs)) = line.split_once(':') {
                    enabled = !rhs.trim().starts_with("False");
                }
            } else if line.contains("'hold_mode'") || line.contains("\"hold_mode\"") {
                if let Some((_, rhs)) = line.split_once(':') {
                    hold_mode = !rhs.trim().starts_with("False");
                }
            }
        }

        if enabled && !key.is_empty() {
            hints.hotkey = format_hotkey(&key);
            hints.hold_mode = hold_mode;
            return;
        }
    }
}

fn extract_quoted_value_after_colon(line: &str) -> Option<String> {
    let (_, rhs) = line.split_once(':')?;
    let rhs = rhs.trim();
    let quote = rhs.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let inner = &rhs[1..];
    let end = inner.find(quote)?;
    Some(inner[..end].to_string())
}

fn parse_py_assign<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let (lhs, rhs) = line.split_once('=')?;
    if lhs.trim() == name {
        Some(rhs.trim())
    } else {
        None
    }
}

pub fn format_hotkey(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "caps_lock" => "Caps".to_string(),
        "num_lock" => "Num".to_string(),
        "scroll_lock" => "Scroll".to_string(),
        "space" => "Space".to_string(),
        "x1" => "Mouse4".to_string(),
        "x2" => "Mouse5".to_string(),
        other => other.to_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_config_client() {
        let tmp = std::env::temp_dir().join("cw_island_test_discovery");
        let _ = fs::create_dir_all(&tmp);
        let cfg = tmp.join("config_client.py");
        fs::write(
            &cfg,
            r#"
class ClientConfig:
    shortcuts = [
        {
            'key': 'caps_lock',
            'type': 'keyboard',
            'hold_mode': False,
            'enabled': True
        },
        {
            'key': 'x2',
            'enabled': False
        }
    ]
    udp_broadcast = True
    udp_broadcast_targets = [('127.255.255.255', 6017)]
    udp_control = False
    udp_control_port = 6018
"#,
        )
        .unwrap();

        let hints = detect_client_settings(Some(&tmp));
        let _ = fs::remove_dir_all(&tmp);

        assert_eq!(hints.hotkey, "Caps");
        assert!(!hints.hold_mode);
        assert!(hints.udp_broadcast);
        assert_eq!(hints.udp_broadcast_port, 6017);
        assert!(!hints.udp_control);
        assert_eq!(hints.udp_control_port, 6018);
    }
}
