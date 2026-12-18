# CapsWriter-Island

[CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline) 的 Windows 桌面悬浮状态栏，使用 Rust 编写（Win32、Direct2D、WASAPI），单文件约 510 KB，免安装。

![演示](assets/demo.gif)

## 简介

CapsWriter-Offline 默认无界面后台运行。日常使用时，如果快捷键没有键盘指示灯，或者采用单击切换录音模式，不太容易确认当前是否正在录音和识别；说话时光标没有落在输入框内，识别出的文字也容易丢失。

CapsWriter-Island 作为独立工具在后台配合运行，不修改 CapsWriter-Offline 的任何文件。它通过读取客户端日志监听录音与识别状态，在屏幕顶部或自定义位置显示实时状态、麦克风波形和识别结果，同时自动保留历史记录供随时回查和复制。

![状态与主题](assets/preview.png)

## 功能说明

- **自动关联与启停控制**：启动时自动检测运行中的 `start_client.exe`，获取安装目录与快捷键配置，无锁轮询 `logs/client_latest.log`（兼容日志截断轮转）。如果已在 CapsWriter 中开启 `udp_broadcast` 或 `udp_control`，也会自动联动。当 CapsWriter-Offline 尚未运行时，右键菜单会直接显示启动入口，也可以在偏好设置里开启“随本工具自动启动 CapsWriter”。
- **录音波形与结果气泡**：待机时收起为小胶囊（支持待机自动隐藏），录音时展开显示实时麦克风波形与计时，识别完成后弹出结果气泡。气泡支持鼠标悬停暂停关闭、一键复制，以及长段文本滚轮滚动查看全文。麦克风仅在录音期间以 WASAPI 共享模式短暂采样，待机时不占用设备；同时提供可选的柔和录音提示音（默认关闭）。
- **本地历史记录**：左键单击胶囊可展开识别历史抽屉，点击任意一条即可复制到剪贴板，记录超过 7 条时支持滚轮翻看与右侧进度条。历史记录默认保存在同目录的 `history.json`（默认保留最近 500 条并自动限制文件体积上限，可在菜单中关闭或一键清空）。
- **多屏与全屏适配**：多显示器环境下默认跟随当前活动窗口所在的屏幕，并自动适配各屏独立 DPI 缩放；前台有全屏视频、游戏或演示文稿时待机胶囊自动临时隐身，按快捷键录音时照常弹出。
- **不抢占输入焦点**：窗口使用 `WS_EX_NOACTIVATE` 并拦截 `WM_MOUSEACTIVATE`，弹出、复制、查看历史和拖拽都不会打断当前软件的输入光标。
- **自绘右键菜单**：右键胶囊或托盘图标弹出 Direct2D 自绘圆角菜单，跟随暗黑 / 浅色主题变化，支持子菜单悬停延迟防误关和键盘方向键导航。菜单内可直接打开 `hot.txt`、`hot-rule.txt` 等热词与配置文件，也支持一键重启 CapsWriter 客户端或全部服务。
- **轻量与透明构建**：不依赖外部运行库，动画收敛后自动停帧并释放工作集内存，待机 CPU 占用接近 0%。内置单实例保护，支持开机自启和 `--toggle` 开关模式，Release 二进制由 GitHub Actions 自动编译发布并附带 SHA-256 校验。

![右键菜单与偏好设置](assets/menu_hotword.png)

## 使用方法

### 直接下载

在 [Releases](https://github.com/rainy-london/CapsWriter-Island/releases) 下载 `CapsWriter-Island.exe`，双击即可运行（启动 CapsWriter-Offline 后会自动连接，也可直接从右键菜单启动）。配置文件 `config.json` 与历史记录 `history.json` 保存在同目录。

常用启动参数如下：

```powershell
CapsWriter-Island.exe                            # 正常启动
CapsWriter-Island.exe --toggle                   # 已运行时退出，未运行时启动（适合做桌面开关快捷方式）
CapsWriter-Island.exe --demo                     # 启动后播放一次演示动画
CapsWriter-Island.exe --capswriter-dir "D:\..."  # 手动指定 CapsWriter-Offline 目录
```

### 从源码编译

需要 Rust（`stable-x86_64-pc-windows-msvc`）与 MSVC 构建工具：

```powershell
git clone https://github.com/rainy-london/CapsWriter-Island.git
cd CapsWriter-Island
cargo test
cargo build --release
```

编译产物位于 `target\release\CapsWriter-Island.exe`。

## 交互方式

| 操作 | 说明 |
| :--- | :--- |
| 左键单击胶囊 | 展开或收起识别历史（开启 `udp_control` 时直接启停录音） |
| 左键拖拽胶囊 | 移动到任意位置，拖到顶部中央会自动吸附对齐 |
| 左键双击胶囊 | 恢复到顶部居中位置 |
| 鼠标滚轮 | 在长文本气泡或历史抽屉上滚动翻看内容 |
| 右键胶囊 / 托盘图标 | 打开菜单：编辑词库与配置、启停 / 重启 CapsWriter、调整外观与偏好设置（支持 `↑/↓/←/→/Enter/Esc` 键盘导航） |

## 配置文件

首次运行会自动生成 `config.json`，常用选项均可在右键菜单中直接调整，字段说明参考 [config.example.json](config.example.json)。

## 开源协议

[MIT License](LICENSE)
