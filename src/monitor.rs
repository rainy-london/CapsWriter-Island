//! Zero-intrusion lock-free log monitor and optional UDP bridge for CapsWriter-Offline.

use crate::discovery::format_hotkey;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum MonitorEvent {
    RecordingStart { hotkey: String },
    RecordingCancel,
    TranscribingStart,
    Result { text: String, latency: f32 },
    ResultRefined { text: String, llm_polished: bool },
    Warning { message: String },
    ServerConnected,
    StatusChanged { connected: bool, label: String },
}

#[derive(Default)]
pub struct LogLineParser {
    in_recording: bool,
    last_result_ts: Option<Instant>,
    last_raw_text: String,
    llm_active_for_last: bool,
}

impl LogLineParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse_line(&mut self, line: &str) -> Option<MonitorEvent> {
        let text = line.trim();
        if text.is_empty() {
            return None;
        }

        // 1. Start recording: `[caps_lock] 触发：开始录音`
        if let Some(pos) = text.find("触发：开始录音") {
            let hk = extract_bracket_before(&text[..pos]).unwrap_or_default();
            self.in_recording = true;
            return Some(MonitorEvent::RecordingStart {
                hotkey: if hk.is_empty() {
                    String::new()
                } else {
                    format_hotkey(&hk)
                },
            });
        }

        if text.contains("录音状态已更新:") && text.contains("recording=True") {
            if !self.in_recording {
                self.in_recording = true;
                return Some(MonitorEvent::RecordingStart {
                    hotkey: String::new(),
                });
            }
            return None;
        }

        // 2. Cancel recording (too short)
        if text.contains("取消录音任务") {
            self.in_recording = false;
            return Some(MonitorEvent::RecordingCancel);
        }

        // 3. Finish recording -> Transcribing
        if text.contains("释放：完成录音") {
            self.in_recording = false;
            return Some(MonitorEvent::TranscribingStart);
        }

        if text.contains("录音任务完成，任务ID:") {
            if self.in_recording {
                self.in_recording = false;
                return Some(MonitorEvent::TranscribingStart);
            }
            return None;
        }

        // 4. Final recognition result: `收到最终识别结果: <text>, 时延: <delay>s`
        if let Some(idx) = text.find("收到最终识别结果:") {
            self.in_recording = false;
            let after = &text[idx + "收到最终识别结果:".len()..];
            if let Some(lat_idx) = after.rfind(", 时延:") {
                let asr_text = after[..lat_idx].trim().to_string();
                let lat_str = after[lat_idx + ", 时延:".len()..]
                    .trim()
                    .trim_end_matches('s')
                    .trim();
                let latency = lat_str.parse::<f32>().unwrap_or(0.0);
                self.last_result_ts = Some(Instant::now());
                self.last_raw_text = asr_text.clone();
                self.llm_active_for_last = false;
                return Some(MonitorEvent::Result {
                    text: asr_text,
                    latency,
                });
            }
        }

        // 4b. Detect genuine LLM role processing (as opposed to simple strip_punc / hotword replacement)
        if text.contains("开始 LLM 核心处理") {
            self.llm_active_for_last = true;
            return None;
        }

        // 5. Post-processed final typed output: `output_text: keyboard.write '<final>'`
        if let Some(idx) = text.find("output_text: keyboard.write '") {
            if self
                .last_result_ts
                .map(|t| t.elapsed() < Duration::from_millis(8000))
                .unwrap_or(false)
            {
                let after = &text[idx + "output_text: keyboard.write '".len()..];
                if let Some(final_text) = after.strip_suffix('\'') {
                    let clean = final_text.trim();
                    if !clean.is_empty() && clean != self.last_raw_text {
                        self.last_raw_text = clean.to_string();
                        let llm_polished = self.llm_active_for_last;
                        return Some(MonitorEvent::ResultRefined {
                            text: clean.to_string(),
                            llm_polished,
                        });
                    }
                }
            }
            return None;
        }

        // 6. Server connection alerts
        if text.contains("服务端未连接，无法发送音频数据")
            || text.contains("无法发送消息：WebSocket 未连接")
            || text.contains("连接异常中断")
            || (text.contains("连接服务端") && text.contains("被拒绝或超时"))
        {
            self.in_recording = false;
            return Some(MonitorEvent::Warning {
                message: "服务端未连接".into(),
            });
        }

        if text.contains("WebSocket 建立成功:") {
            return Some(MonitorEvent::ServerConnected);
        }

        None
    }
}

fn extract_bracket_before(prefix: &str) -> Option<String> {
    let trimmed = prefix.trim_end();
    if !trimmed.ends_with(']') {
        return None;
    }
    let open = trimmed.rfind('[')?;
    Some(trimmed[open + 1..trimmed.len() - 1].trim().to_string())
}

pub struct CapsWriterMonitor {
    log_path: Arc<Mutex<Option<PathBuf>>>,
    reset_flag: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    udp_control_host: String,
    udp_control_port: u16,
}

impl CapsWriterMonitor {
    pub fn start<F>(
        initial_log: Option<PathBuf>,
        enable_udp_listener: bool,
        udp_listen_port: u16,
        udp_control_host: String,
        udp_control_port: u16,
        emit: F,
    ) -> Self
    where
        F: Fn(MonitorEvent) + Send + Sync + 'static,
    {
        let log_path = Arc::new(Mutex::new(initial_log));
        let reset_flag = Arc::new(AtomicBool::new(true));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let last_log_result_ts = Arc::new(Mutex::new(None::<Instant>));
        let emit = Arc::new(emit);

        // Log polling thread (open-read-close on size delta so file is NEVER locked on Windows)
        {
            let log_path = Arc::clone(&log_path);
            let reset_flag = Arc::clone(&reset_flag);
            let stop_flag = Arc::clone(&stop_flag);
            let last_log_result_ts = Arc::clone(&last_log_result_ts);
            let emit = Arc::clone(&emit);

            thread::Builder::new()
                .name("cw-log-monitor".into())
                .spawn(move || {
                    let mut offset: u64 = 0;
                    let mut initialized = false;
                    let mut partial: Vec<u8> = Vec::new();
                    let mut parser = LogLineParser::new();
                    let mut transcribing_since: Option<Instant> = None;

                    while !stop_flag.load(Ordering::Relaxed) {
                        if let Some(ts) = transcribing_since {
                            if ts.elapsed() > Duration::from_secs(18) {
                                transcribing_since = None;
                                emit(MonitorEvent::Warning {
                                    message: "识别超时，请检查服务端".into(),
                                });
                            }
                        }

                        if reset_flag.swap(false, Ordering::SeqCst) {
                            offset = 0;
                            initialized = false;
                            partial.clear();
                            transcribing_since = None;
                            let path_opt = log_path.lock().unwrap().clone();
                            if let Some(ref p) = path_opt {
                                if let Ok(meta) = fs::metadata(p) {
                                    offset = meta.len();
                                    initialized = true;
                                    let dir_name = p
                                        .parent()
                                        .and_then(|d| d.parent())
                                        .and_then(|d| d.file_name())
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("CapsWriter-Offline");
                                    emit(MonitorEvent::StatusChanged {
                                        connected: true,
                                        label: format!("已连接日志：{dir_name}"),
                                    });
                                } else {
                                    emit(MonitorEvent::StatusChanged {
                                        connected: false,
                                        label: "等待 CapsWriter-Offline 日志...".into(),
                                    });
                                }
                            } else {
                                emit(MonitorEvent::StatusChanged {
                                    connected: false,
                                    label: "等待 CapsWriter-Offline 日志...".into(),
                                });
                            }
                        }

                        let path_opt = log_path.lock().unwrap().clone();
                        if let Some(ref path) = path_opt {
                            match fs::metadata(path) {
                                Ok(meta) => {
                                    let size = meta.len();
                                    if !initialized {
                                        offset = size;
                                        initialized = true;
                                        let dir_name = path
                                            .parent()
                                            .and_then(|d| d.parent())
                                            .and_then(|d| d.file_name())
                                            .and_then(|s| s.to_str())
                                            .unwrap_or("CapsWriter-Offline");
                                        emit(MonitorEvent::StatusChanged {
                                            connected: true,
                                            label: format!("已连接日志：{dir_name}"),
                                        });
                                    } else if size != offset {
                                        let mut truncated = false;
                                        if size < offset {
                                            offset = 0;
                                            partial.clear();
                                            truncated = true;
                                        }
                                        if let Ok(mut file) = File::open(path) {
                                            if file.seek(SeekFrom::Start(offset)).is_ok() {
                                                let to_read = (size - offset) as usize;
                                                let mut chunk = vec![0u8; to_read];
                                                if let Ok(n) = file.read(&mut chunk) {
                                                    chunk.truncate(n);
                                                    offset += n as u64;
                                                    let lines =
                                                        split_complete_lines(&mut partial, &chunk);
                                                    let skip = if truncated
                                                        && lines
                                                            .first()
                                                            .map(|l| {
                                                                l.starts_with("--- Log truncated at")
                                                            })
                                                            .unwrap_or(false)
                                                    {
                                                        12.min(lines.len())
                                                    } else {
                                                        0
                                                    };
                                                    for line in &lines[skip..] {
                                                        if let Some(evt) = parser.parse_line(line) {
                                                            match &evt {
                                                                MonitorEvent::RecordingStart {
                                                                    ..
                                                                }
                                                                | MonitorEvent::RecordingCancel
                                                                | MonitorEvent::Warning { .. } => {
                                                                    transcribing_since = None;
                                                                }
                                                                MonitorEvent::TranscribingStart => {
                                                                    transcribing_since =
                                                                        Some(Instant::now());
                                                                }
                                                                MonitorEvent::Result { .. } => {
                                                                    transcribing_since = None;
                                                                    *last_log_result_ts
                                                                        .lock()
                                                                        .unwrap() =
                                                                        Some(Instant::now());
                                                                }
                                                                _ => {}
                                                            }
                                                            emit(evt);
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                Err(_) => {
                                    if initialized {
                                        initialized = false;
                                        offset = 0;
                                        emit(MonitorEvent::StatusChanged {
                                            connected: false,
                                            label: "日志文件不可用，等待重连...".into(),
                                        });
                                    }
                                }
                            }
                        }

                        thread::sleep(Duration::from_millis(45));
                    }
                })
                .ok();
        }

        // Optional UDP broadcast listener
        if enable_udp_listener {
            let stop_flag = Arc::clone(&stop_flag);
            let last_log_result_ts = Arc::clone(&last_log_result_ts);
            let emit = Arc::clone(&emit);
            thread::Builder::new()
                .name("cw-udp-listener".into())
                .spawn(move || {
                    let Ok(sock) = UdpSocket::bind(("0.0.0.0", udp_listen_port)) else {
                        return;
                    };
                    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut buf = [0u8; 65535];
                    while !stop_flag.load(Ordering::Relaxed) {
                        if let Ok((n, _)) = sock.recv_from(&mut buf) {
                            let text = String::from_utf8_lossy(&buf[..n]).trim().to_string();
                            if text.is_empty() {
                                continue;
                            }
                            let recent_log = last_log_result_ts
                                .lock()
                                .unwrap()
                                .map(|t| t.elapsed() < Duration::from_millis(2500))
                                .unwrap_or(false);
                            if recent_log {
                                emit(MonitorEvent::ResultRefined {
                                    text,
                                    llm_polished: false,
                                });
                            } else {
                                emit(MonitorEvent::Result { text, latency: 0.0 });
                            }
                        }
                    }
                })
                .ok();
        }

        Self {
            log_path,
            reset_flag,
            stop_flag,
            udp_control_host,
            udp_control_port,
        }
    }

    pub fn set_log_path(&self, new_path: Option<PathBuf>) {
        *self.log_path.lock().unwrap() = new_path;
        self.reset_flag.store(true, Ordering::SeqCst);
    }

    pub fn current_log_path(&self) -> Option<PathBuf> {
        self.log_path.lock().unwrap().clone()
    }

    pub fn send_udp_control(&self, cmd: &str) -> bool {
        let up = cmd.trim().to_ascii_uppercase();
        if up != "START" && up != "STOP" {
            return false;
        }
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
            return false;
        };
        sock.send_to(up.as_bytes(), (&self.udp_control_host[..], self.udp_control_port))
            .is_ok()
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

impl Drop for CapsWriterMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn split_complete_lines(partial: &mut Vec<u8>, chunk: &[u8]) -> Vec<String> {
    partial.extend_from_slice(chunk);
    let mut out = Vec::new();
    let mut start = 0;
    for i in 0..partial.len() {
        if partial[i] == b'\n' {
            let line = String::from_utf8_lossy(&partial[start..=i]).to_string();
            out.push(line);
            start = i + 1;
        }
    }
    if start > 0 {
        partial.drain(..start);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_full_dictation_lifecycle() {
        let mut parser = LogLineParser::new();

        assert_eq!(
            parser.parse_line("20:44:27.184 INFO  [task.py:75 ] [caps_lock] 触发：开始录音"),
            Some(MonitorEvent::RecordingStart {
                hotkey: "Caps".into()
            })
        );
        // Duplicate debug line ignored
        assert_eq!(
            parser.parse_line("20:44:27.185 DEBUG [state.py:117] 录音状态已更新: recording=True"),
            None
        );
        assert_eq!(
            parser.parse_line("20:44:31.204 INFO  [task.py:113] [caps_lock] 释放：完成录音"),
            Some(MonitorEvent::TranscribingStart)
        );
        assert_eq!(
            parser.parse_line(
                "20:44:31.319 INFO  [result_processor.py:193] 收到最终识别结果: 测试 Rust 灵动岛。, 时延: 0.14s"
            ),
            Some(MonitorEvent::Result {
                text: "测试 Rust 灵动岛。".into(),
                latency: 0.14
            })
        );
        // Simple punctuation stripping should NOT claim LLM polishing
        assert_eq!(
            parser.parse_line(
                "20:44:31.321 DEBUG [llm_output_typing.py:123] output_text: keyboard.write '测试 Rust 灵动岛'"
            ),
            Some(MonitorEvent::ResultRefined {
                text: "测试 Rust 灵动岛".into(),
                llm_polished: false,
            })
        );

        // Genuine LLM role processing SHOULD mark llm_polished = true
        assert_eq!(
            parser.parse_line(
                "20:44:40.000 INFO  [result_processor.py:193] 收到最终识别结果: 呃帮我润色一下, 时延: 0.12s"
            ),
            Some(MonitorEvent::Result {
                text: "呃帮我润色一下".into(),
                latency: 0.12
            })
        );
        assert_eq!(
            parser.parse_line("20:44:40.050 DEBUG [llm_handler.py:165] 开始 LLM 核心处理 [角色: 默认] [内容长度: 7]"),
            None
        );
        assert_eq!(
            parser.parse_line(
                "20:44:40.600 DEBUG [llm_output_typing.py:123] output_text: keyboard.write '请帮我润色一下。'"
            ),
            Some(MonitorEvent::ResultRefined {
                text: "请帮我润色一下。".into(),
                llm_polished: true,
            })
        );
    }

    #[test]
    fn test_cancel_empty_and_disconnect() {
        let mut parser = LogLineParser::new();
        assert!(matches!(
            parser.parse_line("[caps_lock] 触发：开始录音"),
            Some(MonitorEvent::RecordingStart { hotkey }) if hotkey == "Caps"
        ));
        assert_eq!(
            parser.parse_line("[caps_lock] 取消录音任务（时间过短）"),
            Some(MonitorEvent::RecordingCancel)
        );
        assert_eq!(
            parser.parse_line("收到最终识别结果: , 时延: 0.08s"),
            Some(MonitorEvent::Result {
                text: String::new(),
                latency: 0.08
            })
        );
        assert_eq!(
            parser.parse_line("服务端未连接，无法发送音频数据"),
            Some(MonitorEvent::Warning {
                message: "服务端未连接".into()
            })
        );
        assert_eq!(
            parser.parse_line("WebSocket 建立成功: ws://127.0.0.1:6016"),
            Some(MonitorEvent::ServerConnected)
        );
    }
}
