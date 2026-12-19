#![windows_subsystem = "windows"]

mod asr;
mod audio_capture;
mod config;
mod controller;
mod discovery;
mod hotkey;
mod hotword;
mod instance_lock;
mod itn;
mod menu;
mod model_manager;
mod monitor;
mod output;
mod renderer;
mod sound;
mod theme;
mod tray;
mod window;

use config::IslandConfig;
use discovery::{detect_client_settings, resolve_client_log_path};
use instance_lock::SingleInstanceGuard;
use std::path::PathBuf;
use window::{post_app_event, render_qc_snapshots, AppEvent, IslandApp};

struct CliArgs {
    config_path: PathBuf,
    capswriter_dir: String,
    demo: bool,
    toggle: bool,
    snapshot_dir: Option<PathBuf>,
}

fn parse_args() -> CliArgs {
    let mut cfg = IslandConfig::default_config_path();
    let mut cw_dir = String::new();
    let mut demo = false;
    let mut toggle = false;
    let mut snapshot_dir = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => demo = true,
            "--toggle" => toggle = true,
            "--config" => {
                if let Some(v) = args.next() {
                    cfg = PathBuf::from(v);
                }
            }
            "--capswriter-dir" => {
                if let Some(v) = args.next() {
                    cw_dir = v;
                }
            }
            "--snapshot" => {
                if let Some(v) = args.next() {
                    snapshot_dir = Some(PathBuf::from(v));
                }
            }
            _ => {}
        }
    }

    CliArgs {
        config_path: cfg,
        capswriter_dir: cw_dir,
        demo,
        toggle,
        snapshot_dir,
    }
}

fn main() {
    let args = parse_args();

    // Offline visual QC mode
    if let Some(dir) = args.snapshot_dir {
        let _ = render_qc_snapshots(&dir);
        let _ = menu::render_menu_qc_snapshots(&dir);
        return;
    }

    // Single-instance guard + --toggle IPC
    let mut guard = SingleInstanceGuard::new();
    if !guard.acquire() {
        if args.toggle {
            SingleInstanceGuard::send_command_to_running("QUIT");
        } else {
            SingleInstanceGuard::send_command_to_running("PING");
        }
        return;
    }

    let mut config = IslandConfig::load(&args.config_path);
    if !args.capswriter_dir.is_empty() {
        config.capswriter_dir = args.capswriter_dir;
    }

    let (cw_dir, log_path, hotkey_label, enable_udp_listener, udp_listen_port, udp_control_port) =
        if config.is_standalone() {
            (
                None,
                None,
                config.display_hotkey(),
                false,
                config.udp_listen_port,
                config.udp_control_port,
            )
        } else {
            let (cw_dir, log_path) =
                resolve_client_log_path(&config.capswriter_dir, &config.log_file);
            let hints = detect_client_settings(cw_dir.as_deref());

            let hotkey_label = if !config.hotkey_label.is_empty() {
                config.hotkey_label.clone()
            } else if !hints.hotkey.is_empty() {
                hints.hotkey.clone()
            } else {
                "Caps".to_string()
            };

            let enable_udp_listener = config.enable_udp_listener || hints.udp_broadcast;
            let udp_listen_port = if config.enable_udp_listener {
                config.udp_listen_port
            } else {
                hints.udp_broadcast_port
            };
            let enable_udp_control = config.enable_udp_control || hints.udp_control;
            config.enable_udp_control = enable_udp_control;
            let udp_control_port = if hints.udp_control_port > 0 {
                hints.udp_control_port
            } else {
                config.udp_control_port
            };
            (
                cw_dir,
                log_path,
                hotkey_label,
                enable_udp_listener,
                udp_listen_port,
                udp_control_port,
            )
        };

    let _ = IslandApp::run(
        args.config_path,
        config,
        cw_dir,
        log_path,
        hotkey_label,
        enable_udp_listener,
        udp_listen_port,
        udp_control_port,
        args.demo,
        |hwnd_raw, queue| {
            guard.start_ipc_server(move |cmd| {
                post_app_event(hwnd_raw, &queue, AppEvent::Ipc(cmd));
            });
        },
    );

    guard.release();
}
