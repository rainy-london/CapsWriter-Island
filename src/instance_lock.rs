//! Single-instance Win32 Mutex guard and lightweight localhost TCP IPC for `--toggle`.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

pub struct SingleInstanceGuard {
    mutex_handle: Option<HANDLE>,
    stop_flag: Arc<AtomicBool>,
    ipc_file: PathBuf,
}

impl SingleInstanceGuard {
    pub fn new() -> Self {
        Self {
            mutex_handle: None,
            stop_flag: Arc::new(AtomicBool::new(false)),
            ipc_file: Self::default_ipc_file(),
        }
    }

    fn default_ipc_file() -> PathBuf {
        std::env::temp_dir().join("capswriter_island.ipc")
    }

    /// Acquire the named Win32 mutex. Returns `true` if this is the primary instance.
    pub fn acquire(&mut self) -> bool {
        unsafe {
            match CreateMutexW(None, false, w!("Local\\CapsWriterIsland_SingleInstance_v1")) {
                Ok(handle) => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        let _ = CloseHandle(handle);
                        false
                    } else {
                        self.mutex_handle = Some(handle);
                        true
                    }
                }
                Err(_) => true,
            }
        }
    }

    pub fn start_ipc_server<F>(&self, on_command: F)
    where
        F: Fn(String) + Send + 'static,
    {
        let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        let _ = fs::write(&self.ipc_file, addr.port().to_string());
        let _ = listener.set_nonblocking(true);

        let stop = Arc::clone(&self.stop_flag);
        thread::Builder::new()
            .name("island-ipc".into())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
                            let mut buf = [0u8; 128];
                            if let Ok(n) = stream.read(&mut buf) {
                                let cmd = String::from_utf8_lossy(&buf[..n])
                                    .trim()
                                    .to_ascii_uppercase();
                                if !cmd.is_empty() {
                                    on_command(cmd);
                                }
                            }
                            let _ = stream.write_all(b"OK");
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(60));
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok();
    }

    pub fn send_command_to_running(cmd: &str) -> bool {
        let ipc_file = Self::default_ipc_file();
        let Ok(port_str) = fs::read_to_string(&ipc_file) else {
            return false;
        };
        let Ok(port) = port_str.trim().parse::<u16>() else {
            return false;
        };
        let addr = format!("127.0.0.1:{port}");
        let Ok(mut stream) =
            TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(1200))
        else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
        if stream.write_all(cmd.as_bytes()).is_err() {
            return false;
        }
        let mut resp = [0u8; 8];
        matches!(stream.read(&mut resp), Ok(n) if &resp[..n] == b"OK")
    }

    pub fn release(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let _ = fs::remove_file(&self.ipc_file);
        if let Some(h) = self.mutex_handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn test_ipc_roundtrip() {
        let guard = SingleInstanceGuard::new();
        let (tx, rx) = mpsc::channel();
        guard.start_ipc_server(move |cmd| {
            let _ = tx.send(cmd);
        });
        thread::sleep(Duration::from_millis(40));
        assert!(SingleInstanceGuard::send_command_to_running("QUIT"));
        let received = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(received, "QUIT");
    }
}
