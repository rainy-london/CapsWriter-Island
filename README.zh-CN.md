# CapsWriter-Island

[English](README.md) | 简体中文

一体化的 Windows 纯 Rust 离线语音输入工具，自带桌面灵动岛悬浮状态栏与内置模型管理，主程序约 3.2 MB，解压即用，无需下载原版 Python 程序或配置任何运行环境。

![演示](assets/demo.gif)

## 简介

本项目的思路和热词格式源自 [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline)（MIT）。在 `v1.0.0` 之前，CapsWriter-Island 只是一个配合原版使用的外挂悬浮窗，需要先自行下载并运行 Python 版的 CapsWriter-Offline，再由本工具读取它的日志来显示录音状态和结果气泡，平时要同时维护服务端、客户端和悬浮窗几个进程。

从 `v1.0.0` 开始，我们已经把语音识别的核心流程和悬浮窗完整合并到了同一个 Rust 程序里，做成了真正独立的一体化软件，不再需要下载或依赖原版 Python 程序。按下快捷键后，程序直接通过 WASAPI 采集 16 kHz 音频并驱动实时波形，松开后调用同目录 `runtime/` 下的 ONNX Runtime（DirectML / CPU）和 llama.cpp（Vulkan / CPU）完成离线推理，再经过内置的音素热词纠错与中文数字规整（ITN）后自动输入到当前光标位置，全部环节都在单个进程内完成。如果老用户仍习惯配合原有的 CapsWriter-Offline 使用，也可以在右键菜单的「运行模式」里切回伴侣模式。

![状态与主题](assets/preview.png)

## 离线模型管理

为了控制安装包体积，压缩包内没有预置模型权重，首次启动或在菜单里打开「模型管理」后可以直接在悬浮窗内按需下载。管理抽屉提供加速镜像与 GitHub 直连切换并默认复用 Windows 系统代理，也支持直接导入电脑里已有的本地模型目录（同盘通过 NTFS 硬链接导入，不会多占一份硬盘空间）；切换或删除模型时程序会先自动卸载当前引擎并释放显存，删除前需要二次点击确认，避免误删。

![内置模型管理抽屉](assets/models_manager.png)

| 模型 | 推理后端 | 下载体积 | 说明 |
| :--- | :--- | :--- | :--- |
| **Qwen3-ASR 1.7B (Q5_K)** | DirectML + Vulkan GPU | ~1.86 GB | 识别准确率和中英混读表现最好，适合独显设备 |
| **Qwen3-ASR 1.7B (Q4_K)** | DirectML + Vulkan GPU | ~1.35 GB | 显存占用更低，识别效果接近 Q5_K |
| **SenseVoice-Small** | DirectML / CPU ONNX | ~414 MB | 体积小、启动快、自带标点，核显或纯 CPU 也能流畅运行 |
| **Fun-ASR-Nano** | DirectML + Vulkan GPU | ~796 MB | 体积与准确率均衡，支持上下文提示 |
| **Paraformer + 标点** | 纯 CPU ONNX（零显存） | ~488 MB | 下载时自动配套拉取 CT-Transformer 标点模型，适合纯 CPU 设备 |

本仓库平时主要利用业余时间维护，如果后续有更值得接入的新离线语音模型，欢迎在 Issue 里提，有空时会陆续补充进来。另外，作者自己日常主要使用 Qwen3-ASR 1.7B，其余几套模型虽然都已完整测通，但日常不会高频盯着维护，使用过程中如果遇到问题，同样欢迎提 Issue 反馈。

## 功能说明

- **多引擎本地推理**：内置上述四套离线语音识别引擎的音频特征提取与解码逻辑，动态加载 `runtime/` 下的 ONNX Runtime 与 llama.cpp 运行库，支持在菜单里开关 GPU 硬件加速或回退纯 CPU 推理。
- **全局快捷键与原生上屏**：通过 Win32 低级键盘与鼠标钩子监听热键，默认长按 `CapsLock` 说话（短按自动透传，不影响大小写切换），也可在菜单或配置中改为单击切换、右 `Alt`、功能键或鼠标侧键。文字默认使用 `SendInput` 直接输入，不改动剪贴板内容；针对微信、Telegram 等软件会自动改用粘贴并还原原有剪贴板，也可手动切换。
- **热词纠错与中文 ITN**：兼容 CapsWriter-Offline 的 `hot.txt` 音素热词（支持 `目标词 | 别名 ~~~ 黑名单` 语法，减少误替换）与 `hot-rule.txt` 正则替换，保存文件后自动生效。内置中文口语数字转阿拉伯数字（避开常见成语）和中英文混排空格整理。
- **不抢占焦点的悬浮胶囊**：窗口使用 `WS_EX_NOACTIVATE` 并拦截点击激活，录音、复制、翻看历史和管理模型都不会打断当前输入框光标。待机时收起为小胶囊，录音时展开 9 柱实时麦克风声波与计时，识别后弹出结果气泡，支持悬停暂停关闭、一键复制以及长文本滚轮翻看。
- **历史记录、多屏与稳定性**：左键单击胶囊可展开识别历史，默认保存在同目录 `history.json` 并限制条目数与文件体积上限。多屏环境下默认跟随当前活动窗口所在屏幕并适配各屏 DPI，前台全屏时待机胶囊自动避让；显卡驱动更新、休眠唤醒或分辨率变化后会自动重建 Direct2D 表面恢复显示。
- **自绘菜单与双模式切换**：右键胶囊或托盘图标弹出 Direct2D 自绘圆角菜单，支持暗黑磨砂与浅色玻璃两套主题及键盘方向键导航。可在「运行模式」里切回旧版 CapsWriter-Offline 伴侣模式，切换时会自动卸载内置模型释放显存。

![右键菜单与偏好设置](assets/menu_hotword.png)

## 使用方法

### 直接下载

在 [Releases](https://github.com/rainy-london/CapsWriter-Island/releases) 下载 `CapsWriter-Island-v1.0.0-windows-x64.zip`（含主程序与 `runtime/` 推理动态库，免安装），解压后双击 `CapsWriter-Island.exe` 运行。首次启动若未检测到本地模型，会自动打开「模型管理」抽屉，点击任意模型的「下载」或「导入」即可开始使用。

所有用户文件均存放在程序同目录，卸载时直接删除整个目录即可：

- `config.json`：程序配置，完整字段见 [config.example.json](config.example.json)
- `hot.txt` / `hot-rule.txt`：音素热词与正则规则，首次启动自动生成示例
- `history.json`：本地识别历史记录
- `models/`：通过模型管理器下载或导入的离线模型

常用启动参数：

```powershell
CapsWriter-Island.exe                  # 正常启动
CapsWriter-Island.exe --toggle         # 已运行时退出，未运行时启动（适合做桌面开关快捷方式）
CapsWriter-Island.exe --demo           # 启动后播放一次演示动画
CapsWriter-Island.exe --config "path"  # 指定配置文件路径
```

### 从源码编译

需要 Rust（`stable-x86_64-pc-windows-msvc`）与 MSVC 构建工具。依赖均为纯 Rust crate，无需 CMake 或自行编译底层推理库：

```powershell
git clone https://github.com/rainy-london/CapsWriter-Island.git
cd CapsWriter-Island
cargo test
cargo build --release
```

编译产物位于 `target\release\CapsWriter-Island.exe`。独立模式运行需要同目录存在 `runtime/` 动态库（`onnxruntime.dll`、`DirectML.dll`、`llama.dll`、`ggml*.dll`、`libomp.dll`），可直接复用 Release 压缩包中的 `runtime/` 目录。

> **维护提示**：`cargo test` 与 `cargo build --release` 会在 `target\` 下产生数 GB 的中间编译缓存。打包拷贝走 `CapsWriter-Island.exe` 后，记得执行 `cargo clean` 或仅清理中间目录（`Remove-Item -Recurse -Force target\debug, target\release\build, target\release\deps, target\release\incremental, target\release\.fingerprint -ErrorAction SilentlyContinue`）释放磁盘空间。

## 交互方式

| 操作 | 说明 |
| :--- | :--- |
| 长按 / 单击录音热键 | 开始与结束离线语音识别并自动上屏（默认长按 `CapsLock`） |
| 左键单击胶囊 | 展开或收起识别历史；尚未安装模型时直接打开模型管理抽屉 |
| 左键拖拽胶囊 | 移动到任意位置，拖到屏幕顶部中央会自动吸附对齐 |
| 左键双击胶囊 | 恢复到顶部居中位置 |
| 鼠标滚轮 | 在长文本结果气泡或历史抽屉上滚动查看全文 |
| 右键胶囊 / 托盘图标 | 打开菜单，管理模型、编辑热词、切换快捷键、调整外观与偏好设置或切换运行模式 |

## 致谢

- [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline)：启发了本项目的设计方向，并提供兼容的热词语法与社区打包的模型文件。
- 开源模型与推理后端：[Qwen3-ASR](https://github.com/QwenLM/Qwen3-ASR)、[SenseVoice](https://github.com/FunAudioLLM/SenseVoice)、[Fun-ASR](https://github.com/FunAudioLLM/FunASR)、[ONNX Runtime](https://github.com/microsoft/onnxruntime)、[llama.cpp](https://github.com/ggml-org/llama.cpp)。

## 开源协议

[MIT License](LICENSE)
