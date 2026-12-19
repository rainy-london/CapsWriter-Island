# CapsWriter-Island v1.0.0

CapsWriter-Island 现已升级为纯 Rust 独立运行的 Windows 离线语音输入工具（主程序约 3.2 MB，无需 Python 环境），在悬浮胶囊内集成了离线模型的下载、导入、切换与删除管理，同时保留兼容旧版 CapsWriter-Offline 日志联动的伴侣模式。

## 主要更新

- **内置四套纯 Rust 离线语音引擎**：
  - `Qwen3-ASR 1.7B (Q5_K / Q4_K)`：DirectML ONNX + Vulkan llama.cpp，识别准确率与中英混读表现最好。
  - `SenseVoice-Small`：纯 ONNX 轻量引擎，自带标点，CPU 与 GPU 均可流畅运行。
  - `Fun-ASR-Nano`：DirectML + Vulkan 均衡引擎，支持上下文提示。
  - `Paraformer + Punct-CT-Transformer`：纯 CPU 零显存方案，下载时自动配套拉取标点模型。
- **内置模型管理抽屉**：在悬浮窗内直接查看磁盘占用、切换加速镜像或 GitHub 直连、查看实时进度与网速并随时取消；支持本地已有模型目录同盘硬链接导入；切换或删除模型前会自动卸载并释放显存，删除需二次点击确认。
- **本地语音输入与热词处理**：新增 Win32 全局快捷键钩子（支持长按短按透传与单击切换）、WASAPI 16 kHz 录音与 9 柱声波一体化采样、兼容 `hot.txt` 与 `hot-rule.txt` 的纯 Rust 音素热词和正则引擎（修改自动热重载）、中文数字 ITN 规整，以及原生 `SendInput` 上屏（特定应用自动使用剪贴板粘贴并还原）。
- **兼容旧版伴侣模式**：右键菜单「运行模式」支持在独立离线模式与旧版 CapsWriter-Offline 伴侣模式之间随时切换。

## 下载与使用

1. **完整便携包（推荐）**：下载 `CapsWriter-Island-v1.0.0-windows-x64.zip`（含主程序与 `runtime/` 推理动态库），解压后双击 `CapsWriter-Island.exe`。首次启动会自动弹出「模型管理」抽屉，按需下载或导入本地已有模型即可使用。
2. **仅更新主程序**：若同目录已有 `runtime/` 动态库或仅使用伴侣模式，直接下载单独的 `CapsWriter-Island.exe` 覆盖即可。
3. 配置（`config.json`）、热词（`hot.txt` / `hot-rule.txt`）、历史记录（`history.json`）和模型（`models/`）均保存在程序同目录，免安装。
