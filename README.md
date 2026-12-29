# CapsWriter-Island

English | [简体中文](README.zh-CN.md)

An all-in-one, pure-Rust offline voice input app for Windows with a Direct2D Dynamic Island floating HUD and built-in model management. The main binary is ~3.2 MB, portable out of the box, and requires no Python installation or external runtime setup.

![Demo](assets/demo_en.gif)

## Overview

The design and hotword format are inspired by [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline) (MIT). Prior to `v1.0.0`, CapsWriter-Island was only an external overlay companion: you had to download and run the original Python CapsWriter-Offline separately while this app tailed its logs to show recording states and result cards across multiple processes.

Starting with `v1.0.0`, the entire speech recognition pipeline and floating HUD have been merged into a single standalone Rust application, so you no longer need the original Python program. When you trigger the hotkey, the app captures 16 kHz audio via WASAPI with a live waveform, runs offline inference through local ONNX Runtime (DirectML / CPU) and llama.cpp (Vulkan / CPU) libraries under `runtime/`, applies built-in phoneme hotword correction and Chinese Inverse Text Normalization (ITN), and inserts the recognized text at your cursor — all inside one process. If you still prefer running alongside an existing CapsWriter-Offline setup, you can switch back to Companion Mode from the right-click menu at any time.

![States and Themes](assets/preview_en.png)

## Offline Model Management

To keep the release archive lightweight, no model weights are bundled in the zip; on first launch (or via **Model Manager** in the menu), you can download the models you want directly inside the floating drawer. The manager supports switching between mirror proxies and direct GitHub downloads (automatically honoring your Windows system proxy), importing existing local model folders (using NTFS hard links on the same drive to avoid duplicating disk space), switching models at runtime, and deleting models with two-click confirmation after unloading VRAM.

![Built-in Model Manager Drawer](assets/models_manager_en.png)

| Model | Backend | Download Size | Notes |
| :--- | :--- | :--- | :--- |
| **Qwen3-ASR 1.7B (Q5_K)** | DirectML + Vulkan GPU | ~1.86 GB | Best overall accuracy and Chinese-English code-switching; recommended for discrete GPUs |
| **Qwen3-ASR 1.7B (Q4_K)** | DirectML + Vulkan GPU | ~1.35 GB | Lower VRAM footprint with accuracy close to Q5_K |
| **SenseVoice-Small** | DirectML / CPU ONNX | ~414 MB | Compact, fast startup, built-in punctuation; runs smoothly on iGPU or CPU |
| **Fun-ASR-Nano** | DirectML + Vulkan GPU | ~796 MB | Balanced size and accuracy with optional context prompts |
| **Paraformer + Punct** | Pure CPU ONNX (0 VRAM) | ~488 MB | Automatically fetches the paired CT-Transformer punctuation model; suited for CPU-only machines |

This repository is maintained in spare time. If newer offline ASR models are worth adding, feel free to open an Issue and we will look into supporting them as time permits. In daily use the author primarily uses **Qwen3-ASR 1.7B**; while the other models have all passed end-to-end verification, edge cases in them are less likely to be noticed routinely, so please open an Issue if you run into any problem with them.

## Features

- **Multi-Engine Local Inference**: Built-in audio preprocessing and decoding for all four offline ASR model families, dynamically loading ONNX Runtime and llama.cpp from `runtime/`, with a menu toggle for GPU hardware acceleration and CPU fallback.
- **Global Hotkey & Native Text Output**: Uses Win32 low-level keyboard and mouse hooks, defaulting to hold-to-talk on `CapsLock` (short taps pass through normally so Caps Lock still works), and configurable for toggle mode, Right `Alt`, function keys, or mouse side buttons. Text is inserted directly via Unicode `SendInput` without touching your clipboard, with automatic or manual fallback to clipboard paste-and-restore for apps such as WeChat and Telegram.
- **Phoneme Hotwords & Chinese ITN**: Compatible with CapsWriter-Offline's `hot.txt` (`target | alias ~~~ blacklist` syntax to prevent false replacements) and `hot-rule.txt` regex rules, hot-reloading automatically whenever you save. Includes spoken Chinese number normalization (with idiom protection) and CJK/ASCII spacing cleanup.
- **Focus-Free Floating Capsule**: Created with `WS_EX_NOACTIVATE` and mouse-activation interception so recording, copying, browsing history, and managing models never steal focus from your active input field. Collapses to a minimal pill when idle, expands to a 9-bar live WASAPI waveform and timer while recording, and shows a result card with hover-to-pause, one-click copy, and wheel scrolling for long text.
- **Local History, Multi-Monitor & Stability**: Left-clicking the pill opens the recognition history drawer, persisted to `history.json` in the app folder with configurable entry and file-size caps. Automatically follows the active window's monitor with per-monitor DPI scaling, hides while idle over fullscreen apps, and recreates Direct2D surfaces automatically after GPU driver updates, display changes, or sleep/wake.
- **Custom Context Menu & Dual Mode**: Right-click the capsule or tray icon for a Direct2D rounded menu supporting dark and light themes plus keyboard navigation. You can switch between Standalone mode and legacy CapsWriter-Offline Companion mode from **Run Mode**; switching to Companion mode automatically unloads the in-app model to free VRAM.

![Context Menu and Preferences](assets/menu_hotword_en.png)

## Usage

### Direct Download

Download `CapsWriter-Island-v1.0.0-windows-x64.zip` (portable bundle containing the executable and `runtime/` inference DLLs) from [Releases](https://github.com/rainy-london/CapsWriter-Island/releases), extract it anywhere, and launch `CapsWriter-Island.exe`. If no local model is found on first launch, the Model Manager drawer opens automatically so you can download or import one right away.

All user data stays inside the application directory, so uninstalling is just deleting the folder:

- `config.json`: application settings (see [config.example.json](config.example.json) for all fields)
- `hot.txt` / `hot-rule.txt`: phoneme hotwords and regex rules (starter examples generated on first run)
- `history.json`: local recognition history
- `models/`: offline ASR models downloaded or imported through the Model Manager

Common CLI flags:

```powershell
CapsWriter-Island.exe                  # Normal launch
CapsWriter-Island.exe --toggle         # Exit if already running, otherwise start (handy for a desktop toggle shortcut)
CapsWriter-Island.exe --demo           # Play the Dynamic Island animation demo on launch
CapsWriter-Island.exe --config "path"  # Use a custom config.json path
```

### Build from Source

Requires Rust (`stable-x86_64-pc-windows-msvc`) and MSVC build tools. All Rust dependencies are pure-Rust crates, so neither CMake nor local C/C++ builds of the inference engines are needed:

```powershell
git clone https://github.com/rainy-london/CapsWriter-Island.git
cd CapsWriter-Island
cargo test
cargo build --release
```

The release executable is written to `target\release\CapsWriter-Island.exe`. Running in Standalone mode requires the `runtime/` DLL folder (`onnxruntime.dll`, `DirectML.dll`, `llama.dll`, `ggml*.dll`, `libomp.dll`) next to the executable, which can be copied directly from the Release zip.

> **Maintenance tip**: `cargo test` and `cargo build --release` generate several gigabytes of intermediate build artifacts under `target\`. After copying out `CapsWriter-Island.exe`, run `cargo clean` (or remove `target\debug`, `target\release\build`, `target\release\deps`, `target\release\incremental`, and `target\release\.fingerprint`) to reclaim disk space.

## Interactions

| Action | Behavior |
| :--- | :--- |
| Hold / tap recording hotkey | Start and stop offline voice input and insert text (default: hold `CapsLock`) |
| Left-click capsule | Open or close recognition history (opens Model Manager if no model is installed yet) |
| Left-drag capsule | Move anywhere on screen; magnetically snaps to the top-center zone |
| Double-click capsule | Reset position to top-center |
| Mouse wheel | Scroll through long result cards or the history drawer |
| Right-click capsule / tray icon | Open the menu for Model Manager, hotwords, hotkeys, appearance, preferences, and run mode |

## Acknowledgments

- [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline): inspired the project design and provides the compatible hotword syntax and community-packaged model releases.
- Open-source ASR models and runtimes: [Qwen3-ASR](https://github.com/QwenLM/Qwen3-ASR), [SenseVoice](https://github.com/FunAudioLLM/SenseVoice), [Fun-ASR](https://github.com/FunAudioLLM/FunASR), [ONNX Runtime](https://github.com/microsoft/onnxruntime), and [llama.cpp](https://github.com/ggml-org/llama.cpp).

## License

[MIT License](LICENSE)
