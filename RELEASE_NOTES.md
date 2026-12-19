# CapsWriter-Island v1.0.0

CapsWriter-Island 现已升级为纯 Rust 独立运行的 Windows 离线语音输入工具（主程序约 3.2 MB，无需 Python 环境），并在桌面灵动岛中内置了完整的模型下载、导入、热切换与删除管理抽屉，同时保留兼容旧版 CapsWriter-Offline 日志联动的伴侣模式。

## 主要更新

- **四套纯 Rust 离线语音引擎内置**：
  - `Qwen3-ASR 1.7B (Q5_K / Q4_K)`：DirectML ONNX + Vulkan llama.cpp，兼顾高精度与中英混读表现。
  - `SenseVoice-Small`：纯 ONNX 轻量极速引擎，自带标点，CPU 与 GPU 均可流畅运行。
  - `Fun-ASR-Nano`：DirectML + Vulkan 均衡引擎，支持上下文提示词。
  - `Paraformer + Punct-CT-Transformer`：纯 CPU 零显存方案，下载时自动配套拉取标点模型。
- **灵动岛内置模型管理抽屉**：在悬浮窗内直接查看磁盘占用、切换国内加速 / GitHub 直连下载源、实时显示下载进度与网速并支持随时取消；支持对本地已有模型目录进行同盘硬链接秒速导入；切换模型或删除模型前自动安全卸载并释放显存，删除需二次点击确认防误触。
- **原生本地语音输入全链路**：新增 Win32 低级全局快捷键钩子（支持长按短按透传与单击切换）、WASAPI 16 kHz 录音与 9 柱声波一体化采样、纯 Rust 音素 RAG 热词纠错（完整兼容 `hot.txt` 与 `hot-rule.txt`，修改即热重载）、中文数字 ITN 规整，以及不污染剪贴板的原生 `SendInput` Unicode 上屏（支持特定应用自动剪贴板粘贴并还原）。
- **兼容旧版伴侣模式**：右键菜单「运行模式」支持在“内置离线引擎模式”与“旧版 CapsWriter-Offline 伴侣模式”之间随时热切。

## 下载与使用

1. **完整便携包（推荐新用户与独立版用户）**：下载 `CapsWriter-Island-v1.0.0-windows-x64.zip`，解压后双击 `CapsWriter-Island.exe`。首次启动会自动弹出「模型管理」抽屉，按需下载或导入本地已有模型即可使用。
2. **仅升级主程序**：若同目录已有 `runtime/` 动态库或仅使用伴侣模式，直接下载单独的 `CapsWriter-Island.exe` 覆盖即可。
3. 所有配置（`config.json`）、热词（`hot.txt` / `hot-rule.txt`）、历史记录（`history.json`）与模型（`models/`）均存放在程序同目录，不写系统安装目录。
