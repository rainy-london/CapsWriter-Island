//! Safe CapsWriter-Offline process restart and file/folder launcher via ShellExecuteW.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn open_path_in_shell(target: &Path) -> bool {
    if !target.exists() {
        return false;
    }
    let path_h = HSTRING::from(target.as_os_str());
    unsafe {
        let res = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path_h.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        res.0 as usize > 32
    }
}

fn launch_detached_exe(exe_path: &Path, cwd: &Path) -> bool {
    if !exe_path.exists() {
        return false;
    }
    let exe_h = HSTRING::from(exe_path.as_os_str());
    let cwd_h = HSTRING::from(cwd.as_os_str());
    unsafe {
        let res = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(exe_h.as_ptr()),
            PCWSTR::null(),
            PCWSTR(cwd_h.as_ptr()),
            SW_SHOWNORMAL,
        );
        res.0 as usize > 32
    }
}

fn kill_process_tree(exe_name: &str) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/IM", exe_name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

pub struct CapsWriterController {
    busy: Arc<AtomicBool>,
}

impl CapsWriterController {
    pub fn new() -> Self {
        Self {
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    pub fn restart<FStart, FDone>(
        &self,
        cw_dir: Option<PathBuf>,
        mut include_server: bool,
        launch_only: bool,
        on_start: FStart,
        on_done: FDone,
    ) where
        FStart: FnOnce(String),
        FDone: FnOnce(bool, String) + Send + 'static,
    {
        let Some(dir) = cw_dir else {
            on_done(false, "未找到 CapsWriter 目录".into());
            return;
        };
        if !dir.is_dir() {
            on_done(false, "未找到 CapsWriter 目录".into());
            return;
        }
        let client_exe = dir.join("start_client.exe");
        let server_exe = dir.join("start_server.exe");
        if !client_exe.exists() {
            on_done(false, "缺少 start_client.exe".into());
            return;
        }
        if include_server && !server_exe.exists() {
            include_server = false;
        }

        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let label = if launch_only {
            "正在启动 CapsWriter...".to_string()
        } else if include_server {
            "正在重启 CapsWriter...".to_string()
        } else {
            "正在重启客户端...".to_string()
        };
        on_start(label);

        let busy = Arc::clone(&self.busy);
        thread::Builder::new()
            .name("cw-restarter".into())
            .spawn(move || {
                if !launch_only {
                    kill_process_tree("start_client.exe");
                    if include_server {
                        kill_process_tree("start_server.exe");
                    }
                    thread::sleep(Duration::from_millis(950));
                }

                if include_server {
                    if !launch_detached_exe(&server_exe, &dir) {
                        busy.store(false, Ordering::SeqCst);
                        on_done(false, "启动服务端失败".into());
                        return;
                    }
                    thread::sleep(Duration::from_millis(4200));
                }

                if !launch_detached_exe(&client_exe, &dir) {
                    busy.store(false, Ordering::SeqCst);
                    on_done(false, "启动客户端失败".into());
                    return;
                }

                busy.store(false, Ordering::SeqCst);
                let msg = if launch_only {
                    "CapsWriter 已启动".to_string()
                } else if include_server {
                    "CapsWriter 已重启".to_string()
                } else {
                    "客户端已重启".to_string()
                };
                on_done(true, msg);
            })
            .ok();
    }
}
