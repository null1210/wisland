# Wisland · Rust 原生版（Windows 桌面灵动岛）

> **二改声明**：本项目基于 [AsamiAkito/wisland](https://github.com/AsamiAkito/wisland)（MIT License）二改的 [null1210/wisland](https://github.com/null1210/wisland) 的 **Rust 原生重写版**。旧 Python / PySide6 实现已移除，当前仓库只包含 Rust 原生实现。原项目版权归原作者及 contributors 所有，声明见 [NOTICE.md](../NOTICE.md) 与 [LICENSE](../LICENSE)。

`wisland-rs/` 使用 **Rust + wgpu + winit** 编写，直接以 Win32 分层窗口（`UpdateLayeredWindow`）呈现 GPU 自绘画面，不依赖 Python、PySide6 或 Qt，只支持 Windows 10 / 11 x64。

## 功能特性

- **双主题皮肤**
  - **液态玻璃**：离屏 wgpu 折射与色散、柔和阴影、半分辨率背景采样与时间平滑、按背景亮度自适应墨色；折射可在设置中开关。
  - **Create 像素火车票**：像素游戏风的带存根火车票——左侧紫铜存根（奶油色 `NO.` 编号与时间，放歌、新消息、下载状态均保留）+ 方形齿孔 + 羊皮纸主票面；2px 像素切角与斜棱、深板岩像素热 bar（快捷栏）与黄铜选中块、方块电平表滑条、像素箱子暂存、像素天气动效与像素 Tab 抽帧展开动画。灵动岛中点按「主岛 + 存根」整体视觉中点计算。
- **音乐与歌词**：Windows SMTC 会话（网易云 / QQ 音乐 / Spotify / 浏览器等）+ 网易云本地日志增强，显示封面、完整当前歌词（超宽自适应字级，不靠残句截断）、律动条与播放 / 暂停 / 切歌控制。
- **消息预览与叠放**：放歌、视频详情、微信新消息等占用灵动岛时，新预览向上延长叠放而不顶掉原内容；多个微信消息显示账号名称、点击打开对应主面板（不启动新实例），不读取公众号消息。
- **天气与日期**：收起态右侧显示区/县天气、日期与星期；雨天渐变窄条雨丝、雪天冰挂与霜花、炎热纸烧角与灰烬、阴天圆润云朵、雾天像素灯笼等独立动效（可在主页一键开关天气动效）。
- **下载进度与文件/文本暂存**：监控浏览器与下载器任务，收起态显示进度胶囊；拖入收起态开箱暂存，小箱子与暂存页支持按住拖出（OLE `DoDragDrop`），重启保留。
- **截图与录制（底栏左侧快捷按钮 + 控制页「捕获设置」）**：
  - 截图：区域 / 全屏 / 窗口截图，支持延时（0 / 3 / 5 / 10 秒）与格式保存。
  - **拼接截图**：一次截图中连续框选多个区域（数字编号标记顺序），按 **回车** 拼合（右键 / 退格撤销上一块，Esc 取消），拼合后可继续标注。
  - **长截图**：框选区域后自动向下滚动截取，按 Esc 结束并保留已截内容，按像素重叠对齐后纵向拼接。
  - **标注编辑器**：矩形、椭圆、箭头、画笔、高亮、马赛克、文字、序号共 8 种工具。
  - **捕获滤镜**：原图 / 暖调 / 冷调 / 黑白 / 胶片 / 复古 / 鲜艳 / 柔和，附滤镜强度、暗角与颗粒调节。
  - 录制：支持区域 / 全屏录制、系统声音与麦克风开关、延时与保存目录配置。
- **控制页**：音量（Core Audio）、亮度（DDC/CI / WMI）、WLAN 与蓝牙开关、系统代理与捕获设置。
  - **Rclash 系统代理**：与 Rclash 客户端状态同步，开关时同步写入 `preferences.toml`、`sysproxy_backup.json` 与 `sysproxy_dirty.lock`（崩溃安全快照），避免只改注册表被客户端恢复逻辑覆盖；支持查看加速节点地区与延迟。Rclash 本体自动探测常见安装位置（包括 DeskBox 常用/GitHub项目 目录及 `%APPDATA%\Rclash`），未安装 Rclash 时回退普通系统代理逻辑。
- **稳定性与自更新**：后台工作线程 `panic = "unwind"` 隔离并写日志，长时间放置不自行消失；设置页支持吸附边中点、开机自启（写入 `HKCU\...\Run\WislandRust` 静默启动）以及「检查更新并获取」（从 GitHub Releases 直接下载新版 `wisland-rs.exe` 自动替换重启，无 Release 时回退下载 `main` 源码用本机 Cargo 编译）。

## 安装方法

### 方法一：安装脚本（推荐，一条命令搞定安装与快捷方式）

克隆或下载仓库 zip 后，在仓库根目录（`wisland-rs/` 的上一级目录）运行（把 `D:\Wisland` 换成你想要的安装目录）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Destination "D:\Wisland" -Launch
```

脚本会自动从 [最新 Release](https://github.com/null1210/wisland/releases/latest) 下载免安装包 `wisland-rs-setup.zip`（**不需要安装 Rust 或 Python**），把 `wisland-rs.exe` 与便携启动器 `Wisland.vbs` 放进目标目录，在当前用户桌面创建 `Wisland.lnk` 快捷方式，且不覆盖已有的 `data\` 配置。如果 Release 下载失败且本机有 Cargo 工具链，脚本会自动改用源码编译安装。

### 方法二：手动下载免安装包

1. 下载 `https://github.com/null1210/wisland/releases/latest/download/wisland-rs-setup.zip`。
2. 解压到任意目录（例如 `D:\Wisland`）。
3. 双击 `Wisland.vbs` 无黑框后台启动（或直接运行 `wisland-rs.exe`）。
4. 需要桌面快捷方式：右键 `Wisland.vbs` → 发送到 → 桌面快捷方式（或给 `wisland-rs.exe` 创建快捷方式）。

### 给 AI Agent 的一句话部署指令

朋友或你的 Agent 只需收到：

> 将 `https://github.com/null1210/wisland` 上的项目安装到 `D:/地址` 并且创建快捷方式

Agent 按 [INSTALL.md](../INSTALL.md) 克隆仓库并执行 `install.ps1 -Destination "<目标目录>"` 即可完成安装与快捷方式创建。

### 方法三：从源码自行编译

环境要求：Windows 10 / 11 x64、Rust stable（MSVC 工具链）以及 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载。

```powershell
cd wisland-rs
cargo build --release
# 编译产物：target\release\wisland-rs.exe
# 也可双击 build.bat 编译，完成后双击 wisland-rs.vbs 无黑框启动
```

## 配置与数据目录

- 数据目录默认在 exe 同级 `data\`（开发态源码目录运行时为 `wisland-rs/data/`），包含 `config.json`（主题、吸附位置、常驻展开、天气城市、捕获设置、代理端口等）与 `stash.json`（暂存条目）。
- 可用环境变量 `WISLAND_RS_DATA` 指定自定义数据目录。
- 首次启动自动生成默认 `config.json`；仓库 `.gitignore` 已忽略 `data/`、`target/` 与本地配置，不会上传个人数据。

## 运行测试

```powershell
cd wisland-rs
cargo test --release
```
