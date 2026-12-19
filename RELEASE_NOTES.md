# CapsWriter-Island v0.2.2

本次为稳定性修复版本，解决显卡驱动更新、休眠唤醒或显示环境变化后悬浮窗可能渲染失效隐身的问题。

## 修复内容

- **Direct2D 设备丢失自动恢复**：渲染帧时检测 `BindDC`、`EndDraw` 与 `UpdateLayeredWindow` 状态，遇到显卡驱动更新、TDR 重置或 DWM 重启导致的 `D2DERR_RECREATE_TARGET` 失效后，自动重建 Direct2D 渲染目标与离屏表面并立即重绘；驱动重装空窗期内会保持自动重试，完成后自行恢复显示。
- **显示环境变化与置顶维护**：新增监听 `WM_DISPLAYCHANGE`、`WM_DWMCOMPOSITIONCHANGED`、`WM_POWERBROADCAST`、`WM_SETTINGCHANGE` 与资源管理器重启事件，分辨率变化、插拔显示器或休眠唤醒后自动刷新缩放比例并恢复置顶层级。
- **自定义位置边界保护**：当副屏断开或分辨率缩小时，自定义拖拽位置的悬浮窗会自动约束在当前屏幕可见工作区内，避免掉出屏幕外（不覆盖原保存坐标）。

## 使用方式

1. 下载下方附件中的 `CapsWriter-Island.exe`（Windows 10/11 64 位，免安装，约 510 KB）。
2. 双击运行即可自动连接已启动的 `CapsWriter-Offline`（或直接右键启动），配置与历史记录分别保存在同目录的 `config.json` 与 `history.json`。
3. 如需一键开关，可为 `CapsWriter-Island.exe` 创建桌面快捷方式并在目标末尾加上 `--toggle`。
