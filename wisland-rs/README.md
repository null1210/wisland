# Wisland · Rust 原生版（Windows）

> **二改声明**：本项目是基于 [AsamiAkito/wisland](https://github.com/AsamiAkito/wisland)（MIT License）二改的 [null1210/wisland](https://github.com/null1210/wisland) 的 **Rust 原生重写版**。原项目版权归 AsamiAkito 及 wisland contributors 所有，完整声明见仓库根目录 [NOTICE.md](../NOTICE.md) 与 [LICENSE](../LICENSE)。

`wisland-rs/` 用 **Rust + wgpu + winit** 重写核心灵动岛，直接调用 Win32 分层窗口呈现 GPU 自绘的液态玻璃，不再依赖 Python / PySide6 / Qt。

## 当前版本已实现

- **液态玻璃折叠胶囊**：对齐 Python 版液态玻璃质感——wgpu 离屏渲染（三层柔和阴影与骑边轮廓、四角 30px 大圆角、边缘 12 层透镜折射与冷暖色散、湿润内光晕、顶缘 specular、纵向玻璃光泽）+ 半分辨率背景采样与时间平滑 + 按背景局部亮度自适应墨色 + `UpdateLayeredWindow` 逐像素透明合成
- **60fps 悬停展开 / 收起**：两段式弹簧动画（先左右铺宽、再纵向长高），移开 0.3 秒后收起；支持「常驻展开」模式
- **底部图标导航（对齐 Python 版布局）**：
  - 屏底居中排列「主页 / 下载 / 暂存 / 控制 / 设置」五个 Fluent 图标；未选中只显图标，选中项果冻弹簧展开为「图标 + 文字」
  - 展开后鼠标滑到底部任一图标上即自动切换（无需点击，进入图标即排入一次 0ms 定时切页）；选中胶囊为 26→8 纵向渐变滑块并在切换时 Q 弹滑动，页面内容以欠阻尼弹簧淡入上浮；鼠标进入图标时图标向上弹跳并回弹
  - 五个页面按内容自适应面板高度（主页 262 / 下载 318 / 暂存 420 或空态 262 / 控制 318 / 设置 318），切换时玻璃平滑长高或收矮；各页卡片、间距、色板与按钮均按旧版重做
- **系统控制页**（对齐 Python 版 ControlsPage 核心能力）：
  - 音量滑块：拖动即时调节默认播放设备主音量（Core Audio），松手/自动回读真实值；点击左侧喇叭图标切换静音，调高音量自动取消静音
  - 亮度滑块：优先 DDC/CI 调外接显示器，失败时回退 WMI 调笔记本内屏，支持时显示百分比，不支持时显示「不支持」
  - WLAN / 蓝牙磁贴：WinRT Radio 读取并切换开关，圆形图标弹簧过渡到强调蓝；硬件不可用或系统拒绝时点击直接打开对应 Windows 设置页并收起岛
  - 系统代理磁贴（对齐旧版 Clash Verge 控制）：自动读取 Clash Verge 配置中的 `mixed-port`（默认 7897），检测到 Clash Verge / mihomo 运行时显示；点击直接开关 Windows 系统代理（`ProxyEnable` + `ProxyServer=127.0.0.1:<port>`）并刷新 WinINet 设置，状态实时回读；代理已开启但客户端退出时磁贴仍保留，方便一键关闭避免断网
  - 所有系统调用都在独立后台线程执行，拖动滑块与磁贴动画不阻塞 60fps 渲染
- **开机自启**：已写入当前用户注册表启动项 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` → `WislandRust` = `wscript.exe "<项目>\wisland-rs\wisland-rs.vbs"`，登录后无黑框静默启动 Rust 版；旧 Python 版未写入自启
- **全局字体**：优先加载 `C:\Users\Plume\AppData\Local\Microsoft\Windows\Fonts\原神汉字+Whimscape桌面字体.ttf`（内部 family `HYWenHei`），文件不存在时回退到微软雅黑 UI
- **下载进度**：监控 Chromium 系浏览器下载记录与常见网盘/下载器临时文件；收起态显示下载进度小胶囊，展开后有下载任务页
- **文件 / 文本暂存**：
  - 拖入收起态胶囊：纵向开箱动画 → 松手后收起为「暂存箱」小箱子，直接列出最近暂存条目
  - 小箱子和暂存页条目都支持 **按住拖出**（OLE `DoDragDrop`，文件走 `CF_HDROP`、文本走 `CF_UNICODETEXT`），拖出成功后自动收起；点击可打开文件或复制文本
  - 暂存记录保存在 `data/stash.json`，重启后恢复
- **音乐歌词**（从 Python 版迁移）：
  - 媒体状态：Windows SMTC 会话轮询（网易云 / QQ 音乐 / Spotify / 浏览器等，按优先级选择），网易云音乐本地日志优先并支持其播放状态、进度、歌名、歌手、专辑、时长与封面
  - 收起态音乐胶囊：左侧专辑封面、居中歌词（换行 0.32s 上移淡入过渡，超长句 34px/s 跑马灯）或「歌名 · 歌手」、右侧 4 根律动条与可直接点击的播放/暂停键；宽度按整首最长歌词动态伸缩
  - 收起态滚轮切换「时钟 / 音乐」两视图（带淡入位移过渡）
  - 主页播放卡：封面、歌名 · 歌手、来源/歌词状态、进度条与时间、上一首 / 播放暂停 / 下一首；封面悬停弹簧放大上浮并叠加封面主色柔光，进度条悬停加粗，点击跳转进度
  - 歌词抓取：网易云音乐搜索匹配（标题 + 时长 ±8s）→ LRCLIB 兜底，解析 LRC 多时间戳、去除开头制作信息、读取翻译行，带缓存、失败重试与冷却
  - 控制与封面：SMTC 播放/暂停/切歌/跳转，失败时回退系统媒体键；封面读取 SMTC 缩略图或下载网易云封面，中心方裁后转 RGBA 并提取主色
- **系统托盘与设置**：托盘显示/收起、退出；设置页可切换常驻展开、开关液态玻璃折射、打开数据目录
- **单实例数据继承**：首次运行可从上一级 Python 版的 `config.json` 继承位置与展开方式，并复制 `data/stash.json`

> 微信 / QQ / 邮箱消息、免费翻译、实时字幕、天气、Clash Verge 模式 / 节点 / TUN 卡片与下载器卡片等仍由仓库根目录的 Python 完整版提供，后续再逐步迁移到 Rust 版。

## 环境要求

- Windows 10 / 11 x64
- Rust stable（MSVC 工具链，需安装 Visual Studio Build Tools 的「使用 C++ 的桌面开发」）
- 首次构建需要联网拉取 crates（网络受限时可配置代理）

## 构建与运行

```powershell
cd wisland-rs
cargo build --release
.\target\release\wisland-rs.exe
```

也可以直接双击本目录的 **`build.bat`** 重新编译，或双击 **`wisland-rs.vbs`** 无黑框启动（桌面另有 `Wisland-Rust` 快捷方式）。

## 数据目录与环境变量

- 默认数据目录：`wisland-rs/data/`（`config.json`、`stash.json`）
- `WISLAND_RS_DATA`：自定义数据目录
- `WISLAND_RS_DEMO=1`：演示模式（模拟两个下载任务，便于查看下载胶囊与下载页）
- `WISLAND_RS_DEMO_MEDIA=1`：音乐演示模式（注入虚拟歌曲、封面与原创示例歌词，便于验收音乐胶囊与主页播放卡）
- `WISLAND_RS_PERF=1`：在 stderr 输出渲染/呈现耗时日志

默认数据目录首次启动时的继承逻辑：若数据目录位于 `wisland-rs/data`，会读取上一级 Python 版根目录的 `config.json`（`island.pos`、`expand_mode`）并复制 `data/stash.json`，不修改原 Python 版数据。

## 操作

- 收起态在胶囊上滚动鼠标滚轮：在「时钟」与「音乐歌词」两视图间切换
- 收起态音乐胶囊右侧播放键可直接点击；展开到主页后，播放卡支持封面悬停、进度条点击跳转、上一首 / 播放暂停 / 下一首
- 鼠标移到收起胶囊上自动展开，移开自动收起；首页可切换「常驻展开」
- 展开后鼠标滑过底部 Tab 图标即切页，无需点击；Tab 图标会弹跳一次，选中滑块与页面内容带 Q 弹过渡
- 控制页：拖动音量 / 亮度滑块即时生效；点击音量滑块左侧图标切换静音；点击 WLAN / 蓝牙磁贴切换开关（不可用时打开系统设置）；Clash Verge 运行时点击「系统代理」磁贴开关 Windows 系统代理
- 把文件拖到收起胶囊上：胶囊像箱子一样纵向打开，松手后显示暂存小箱子（最近 2 条）
- 在小箱子或暂存页中按住条目向外拖：拖到桌面 / 资源管理器 / 支持文本拖放的窗口即可拖出，成功后自动收起
- 点击暂存条目：文件在资源管理器中定位，文本复制到剪贴板
- 托盘图标左键切换展开/收起，右键菜单可退出

## 技术栈

`winit 0.30` · `wgpu 30` · `glyphon 0.12` · `windows 0.62`（WinRT SMTC）· `tray-icon 0.28` · `rusqlite 0.32`（bundled）· `ureq 2` · `image 0.25` · `serde` / `serde_json`

## 许可证

MIT License，详见根目录 [LICENSE](../LICENSE)。