# Wisland Rust 原生版 · 安装说明（给用户 / AI Agent）

仓库地址：<https://github.com/null1210/wisland>

本仓库同时包含旧 Python 版（根目录）和 **Rust 原生版（`wisland-rs/`）**。如果要安装的是 Rust 原生灵动岛，请以本说明为准，**不要运行根目录的 Python `setup.bat`**。

## 一句话安装

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Destination "D:\你的安装目录"
```

示例：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Destination "D:\Wisland"
```

脚本会自动完成：

1. 下载仓库最新 Release 的预编译包 `wisland-rs-setup.zip`（无需 Rust / Python 环境）；
2. 把 `wisland-rs.exe` 与便携启动器 `Wisland.vbs` 放到 `D:\你的安装目录`；
3. 在当前用户桌面创建 `Wisland.lnk` 快捷方式（指向 `wscript.exe` 启动 `Wisland.vbs`，无黑框运行，工作目录为安装目录）；
4. 不覆盖已有 `data\` 配置与暂存数据。

可选参数：

- `-Launch`：安装完成后立即启动 Wisland；
- `-NoShortcut`：不创建桌面快捷方式；
- `-ShortcutName "名称"`：自定义企业快捷方式名称（默认 `Wisland`）。

## 如果脚本无法下载 Release

`install.ps1` 会尝试直连、系统代理、环境变量代理和本机常见代理端口（`127.0.0.1:7897` / `7890`）。如果仍然下载失败：

1. 先执行 `git clone https://github.com/null1210/wisland.git`（已克隆可跳过）并进入仓库根目录；
2. 重新运行上面的 `install.ps1` 命令。脚本会自动改为使用本机 Cargo 从 `wisland-rs/` 编译 Release 后再安装；
3. 需要本机已安装 Rust（MSVC 工具链）和 Visual Studio「使用 C++ 的桌面开发」组件。

也可以手动从仓库 Releases 页面下载 `wisland-rs-setup.zip`，解压到目标目录后双击 `Wisland.vbs`，再右键 `wisland-rs.exe` → 发送到 → 桌面快捷方式。

## 卸载

先在托盘图标右键退出 Wisland，关闭设置中的开机自启，然后删除安装目录和桌面 `Wisland.lnk` 即可。`data\` 中保存配置和暂存数据，按需保留或删除。

## 给 AI Agent 的执行要点

当用户说「将 `https://github.com/null1210/wisland` 上的项目安装到 `D:/某目录` 并且创建快捷方式」时：

1. 这是 Windows Rust 原生灵动岛项目，不是根目录的 Python 版；
2. 将仓库克隆（或下载 `https://github.com/null1210/wisland/archive/refs/heads/main.zip` 并解压）到临时目录；
3. 在仓库根目录运行：
   `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Destination "<用户指定目录>"`
4. 确认脚本输出 `Installed:`、`Shortcut:` 且退出码为 0；如果下载 Release 失败，按上一节保留仓库源码让脚本走 Cargo 编译兜底；
5. 不要自行运行 `setup.bat`（那是 Python 版），也不要覆盖用户已有的 `data\`。