# CapsWriter-Island v0.1.0

[CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline) 的 Windows 桌面悬浮状态栏，使用 Rust（Win32 + Direct2D + WASAPI）编写，免安装单文件约 460 KB。

## 主要功能

- 自动查找运行中的 `CapsWriter-Offline` 目录与快捷键配置，无锁监听 `client_latest.log`，不改动原程序文件
- 录音时展开胶囊显示 WASAPI 实时音量波形与计时，识别完成后弹出结果气泡，支持悬停暂停关闭和一键复制
- 窗口启用 `WS_EX_NOACTIVATE` 并拦截 `WM_MOUSEACTIVATE`，不抢占当前输入框焦点
- 左键单击胶囊查看最近 20 条识别记录，点击即复制
- 右键菜单支持直接打开 `hot.txt`、`hot-rule.txt` 等配置文件，支持一键重启客户端或全部服务
- 支持暗黑/浅色主题、顶部居中/右下角/自由拖拽、待机自动隐藏、开机自启与 `--toggle` 开关模式

## 使用方式

1. 下载下方附件中的 `CapsWriter-Island.exe`（Windows 10/11 64 位，免安装）。
2. 启动 `CapsWriter-Offline` 后双击运行即可自动连接，配置保存在同目录的 `config.json`。
3. 如需一键开关，可为 `CapsWriter-Island.exe` 创建桌面快捷方式并在目标末尾加上 `--toggle`。
