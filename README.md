# CapsWriter-Island

Windows 离线语音输入工具与桌面悬浮胶囊，使用纯 Rust（Win32、Direct2D、WASAPI）编写，主程序约 3.2 MB，解压即用，不依赖 Python 环境。

项目思路与热词格式源自 [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline)（MIT）。从 `v1.0.0` 起，CapsWriter-Island 已内置完整的本地录音、离线语音识别推理、音素热词纠错、中文数字规整（ITN）与自动上屏功能，并在胶囊内集成了模型管理抽屉，可以直接下载、本地导入、切换和删除离线语音模型；同时保留兼容旧版 CapsWriter-Offline 日志联动的伴侣模式，老用户升级后可按需切换。

![演示](assets/demo.gif)

## 为什么做 v1.0 独立版

早期版本只负责监听 CapsWriter-Offline 的日志来显示录音状态与结果气泡，实际使用时仍要同时维护一套 Python 服务端、客户端和悬浮窗进程，偶尔录音卡死还需要手动重启，更换模型也要手工下载解压和修改配置路径。

`v1.0.0` 把整条语音输入链路直接写进同一个 Rust 进程里。按下快捷键后，程序用 WASAPI 采集 16 kHz 音频并驱动实时波形，松开后直接调用本地 ONNX Runtime（DirectML / CPU）与 llama.cpp（Vulkan / CPU）动态库完成推理，再经由纯 Rust 音素热词库、正则规则和中文数字规整处理后通过原生 `SendInput` 上屏。整套流程不需要安装 Python 或额外运行时，也不在后台额外起服务进程。

![状态与主题](assets/preview.png)

## 内置模型与管理抽屉

软件内不预打包任何体积庞大的模型权重。首次启动或右键点击「模型管理」后，悬浮窗会展开内置管理抽屉，支持四套离线语音模型的一键下载（多镜像自动回退，默认复用 Windows 系统代理）、本地已有目录秒速导入（同盘使用 NTFS 硬链接，不重复占空间）、运行时热切换，以及释放显存后的二次确认安全删除。

![内置模型管理抽屉](assets/models_manager.png)

| 模型 | 推理后端 | 压缩包体积 | 特点与适用场景 |
| :--- | :--- | :--- | :--- |
| **Qwen3-ASR 1.7B (Q5_K)** | DirectML + Vulkan GPU | ~1.86 GB | 识别准确率和中英混读表现最好，适合独显设备 |
| **Qwen3-ASR 1.7B (Q4_K)** | DirectML + Vulkan GPU | ~1.35 GB | 显存占用更低，识别效果接近 Q5_K |
| **SenseVoice-Small** | DirectML / CPU ONNX | ~414 MB | 体积小、启动快、自带标点，核显或纯 CPU 也能流畅运行 |
| **Fun-ASR-Nano** | DirectML + Vulkan GPU | ~796 MB | 体积与准确率均衡，支持上下文提示 |
| **Paraformer + 标点** | 纯 CPU ONNX（零显存） | ~488 MB | 自动配套下载 CT-Transformer 标点模型，适合纯 CPU 办公机 |

## 主要功能

- **多引擎本地推理**：纯 Rust 实现 Whisper Slaney Mel、FunASR/SenseVoice HTK Mel+LFR、Kaldi Fbank+CMVN、GGUF 量化嵌入表直读与 SentencePiece 词表解析，动态加载 `runtime/` 下的 ONNX Runtime 与 llama.cpp 库，支持 GPU 硬件加速开关与纯 CPU 回退。
- **全局快捷键与原生上屏**：通过 Win32 低级键盘与鼠标钩子监听录音热键，默认使用 `CapsLock` 长按说话（短按自动透传，不影响大小写切换），也支持在菜单或配置中改为单击切换、右 `Alt`、功能键或鼠标侧键。识别结果默认通过 `SendInput` 直接输入，不污染剪贴板；针对微信、Telegram 等软件可自动或手动切换为“粘贴后还原原剪贴板”模式。
- **音素热词、正则规则与中文 ITN**：完整兼容 CapsWriter-Offline 的 `hot.txt`（支持 `目标词 | 别名 ~~~ 上下文黑名单` 语法，避免专业词误替换日常词）与 `hot-rule.txt` 正则替换，文件保存后自动热重载，无需重启软件。同时内置中文口语数字转阿拉伯数字（保护常见成语）与中英文混排空格整理。
- **不抢焦点的桌面灵动岛**：窗口启用 `WS_EX_NOACTIVATE` 并拦截点击激活，录音、复制、查看历史和管理模型都不会打断当前输入框的光标。待机收起为小胶囊，录音展开实时 9 柱声波与计时，识别完成后显示结果气泡（支持悬停暂停倒计时、一键复制与长文本滚轮翻看）。
- **本地历史、多屏与稳定性**：左键单击胶囊可展开识别历史抽屉，默认持久化到同目录 `history.json`（保留上限与体积上限可控）。多屏环境下默认跟随当前活动窗口所在屏幕并适配独立 DPI，全屏视频或游戏时待机胶囊自动避让；显卡驱动更新、休眠唤醒或分辨率切换导致 Direct2D 表面失效时会自动重建恢复。
- **自绘菜单与双模式兼容**：右键胶囊或托盘图标打开 Direct2D 自绘圆角菜单（暗黑磨砂 / 浅色玻璃双主题，支持键盘方向键导航）。如果仍习惯配合原有 CapsWriter-Offline 服务端使用，可在「运行模式」里一键切回旧版伴侣模式，切换时自动卸载内置模型以释放显存。

![右键菜单与偏好设置](assets/menu_hotword.png)

## 使用方法

### 直接下载（推荐）

在 [Releases](https://github.com/rainy-london/CapsWriter-Island/releases) 下载便携压缩包 `CapsWriter-Island-v1.0.0-windows-x64.zip`（包含主程序与 `runtime/` 推理动态库，免安装），解压到任意目录后双击 `CapsWriter-Island.exe` 运行。首次启动若未检测到本地模型，会自动展开「模型管理」抽屉，点击任意模型的「下载」或「导入」即可开始使用。

所有用户数据均保存在程序同目录，卸载时直接删除文件夹即可：

- `config.json`：程序配置（字段说明见 [config.example.json](config.example.json)）
- `hot.txt` / `hot-rule.txt`：音素热词与正则替换规则（首次启动自动生成示例）
- `history.json`：本地识别历史记录
- `models/`：通过模型管理器下载或导入的离线模型

常用启动参数：

```powershell
CapsWriter-Island.exe                  # 正常启动
CapsWriter-Island.exe --toggle         # 已运行时退出，未运行时启动（适合做桌面一键开关快捷方式）
CapsWriter-Island.exe --demo           # 启动后播放一次灵动岛演示动画
CapsWriter-Island.exe --config "path"  # 指定配置文件路径
```

### 从源码编译

需要 Rust（`stable-x86_64-pc-windows-msvc`）与 MSVC 构建工具，项目依赖全部为纯 Rust crate，无需 CMake 或本地 C/C++ 编译推理引擎：

```powershell
git clone https://github.com/rainy-london/CapsWriter-Island.git
cd CapsWriter-Island
cargo test
cargo build --release
```

编译产物位于 `target\release\CapsWriter-Island.exe`。独立模式运行需要同目录下存在 `runtime/` 推理动态库（`onnxruntime.dll`、`DirectML.dll`、`llama.dll`、`ggml*.dll`、`libomp.dll`，可直接复用 Release 压缩包中的 `runtime/` 目录）。

## 交互方式

| 操作 | 说明 |
| :--- | :--- |
| 长按 / 单击录音热键 | 开始与结束离线语音识别并自动上屏（默认长按 `CapsLock`） |
| 左键单击胶囊 | 展开或收起识别历史（尚未安装模型时直接打开模型管理抽屉） |
| 左键拖拽胶囊 | 移动到任意屏幕与位置，拖到顶部中央会自动吸附对齐 |
| 左键双击胶囊 | 恢复到顶部居中位置 |
| 鼠标滚轮 | 在长文本结果气泡或识别历史抽屉上滚动查看全文 |
| 右键胶囊 / 托盘图标 | 打开自绘菜单：模型管理、编辑热词、切换快捷键、外观与偏好设置、运行模式切换 |

## 致谢

- [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline)：启发了本项目的设计方向，并提供兼容的热词语法与社区转换的模型发布包。
- 开源语音模型与推理后端：[Qwen3-ASR](https://github.com/QwenLM/Qwen3-ASR)、[SenseVoice](https://github.com/FunAudioLLM/SenseVoice)、[Fun-ASR](https://github.com/FunAudioLLM/FunASR)、[ONNX Runtime](https://github.com/microsoft/onnxruntime) 与 [llama.cpp](https://github.com/ggml-org/llama.cpp)。

## 开源协议

[MIT License](LICENSE)
