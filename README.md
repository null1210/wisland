# Wisland · Windows 液态灵动岛

> **安装 Rust 原生版 / 给 AI Agent 的一键安装说明**：如果要把 **Rust 原生版（`wisland-rs/`）** 安装到指定目录并创建桌面快捷方式，请直接按 [INSTALL.md](INSTALL.md) 执行：在仓库根目录运行 `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Destination "D:\目标目录"`。脚本优先下载最新 Release 预编译包，无需 Rust / Python 环境；下方根目录内容为旧 Python 完整版说明，**不要对 Rust 版运行 `setup.bat`**。

贴在屏幕边缘的液态毛玻璃胶囊，悬停弹性展开。Windows 10 / 11，Python + PySide6。

> **二改声明**：本项目是基于 [AsamiAkito/wisland](https://github.com/AsamiAkito/wisland)（MIT License）修改的版本，原项目作者为 [AsamiAkito](https://github.com/AsamiAkito) 及 wisland contributors。当前仓库为 [null1210/wisland](https://github.com/null1210/wisland)，二改内容与完整声明见 [NOTICE.md](NOTICE.md) 和文末「来源与致谢」。

> **Rust 原生版**：仓库内的 [`wisland-rs/`](wisland-rs/README.md) 是用 Rust（wgpu + winit）重写的 Windows 原生核心版，可独立编译运行（桌面快捷方式 `Wisland-Rust`）；微信 / 邮箱 / 翻译 / 音乐字幕等功能完整版仍为当前 Python 实现。

<p align="center"><img src="docs/home.png" width="720"></p>

## Windows 安装与卸载

Windows 10 / 11 x64 用户可从源码运行（见下）。本仓库为二改版，当前未发布预编译安装包；原版安装包请前往 [上游项目 Releases](https://github.com/AsamiAkito/wisland/releases/latest)。

卸载时先从托盘右键菜单退出 Wisland，再打开 Windows「设置 → 应用 → 已安装的应用」（Windows 10 为「应用和功能」），找到 Wisland，选择「卸载」。安装目录内的 `config.json`、`data` 和 `models` 会保留，方便重装后继续使用。默认目录是 `%LOCALAPPDATA%\Programs\Wisland`。

### 从源码运行

1. 安装 **Python 3.10 或更新版本**：<https://www.python.org/downloads/windows/>
   （安装时勾选 **Add python.exe to PATH**）。推荐 **Python 3.12 / 3.13 / 3.14.5+**；请避开 Python 3.14.0–3.14.4——它们的增量式垃圾回收（GC）有已知缺陷，会在运行中偶发无报错闪退（0xc0000005），升级到 3.14.5 或更新版本即可修复。
2. 获取本项目源码：运行 `git clone https://github.com/null1210/wisland.git`，或在仓库页面点击 **Code → Download ZIP** 后解压。
   路径里最好不要有特殊字符。
3. 双击 **`setup.bat`**：自动创建 `.venv`、补齐 pip、安装依赖（PyPI 连不上时自动改用清华镜像），需要几分钟。
4. 双击 **`wisland.vbs`** 启动。还没运行过 `setup.bat` 时，它会提示并帮你运行。

开机自启：右键灵动岛 → 开机自启。

卸载源码版时，先取消「开机自启」并从托盘退出。如果要保留设置、单词本或模型，先备份 `config.json`、`data` 和 `models`，然后删除解压出的项目文件夹。

## 功能

- **液态外形**：与屏幕边缘以表面张力相连；按住拖动会拉丝、断开，松手吸附到最近的边缘。吸附左右侧边时，收起态的每一种卡片（时间天气、音乐、字幕、临时提示、新消息）都改成窄而高的纵向排版，文字自上而下排列，不再横向伸出屏幕；展开面板同样是纵向布局，导航自动收成图标
- **悬停展开**：先沿吸附边方向向两端铺开（贴底/顶时左右先伸出，贴左/右边时上下先伸出，带轻微回弹），再长出垂直方向，约 0.5 秒停住；收起时略快于展开
- **悬停切页**：展开后把鼠标移到顶部导航的任意图标上，立刻切到那一页，不必点击、也没有停留延迟；切页时新页面从下方 16 像素用欠阻尼弹簧弹入，导航底块的位置和宽度也由弹簧驱动，滑过去时会轻微回弹
- **收起态**：时间天气 / 正在播放，滚轮切换；开始播放音乐时自动显示**滚动歌词**（加宽显示完整一句，右侧可直接播放 / 暂停）；实时字幕时上原文、下译文两行显示；新消息、音量等临时提示以动画浮现
- **新消息预览**：QQ / 微信 / 邮件到达时，收起态直接显示「来源、时间、发送者、未读总数」；鼠标悬停会再展开具体通知正文，不直接打开整个应用。停留 8 秒后回到原视图（悬停时暂停倒计时，全部已读则立即收回；开着「极简细边」时会临时放出完整胶囊，悬停读正文期间不会缩回）。消息预览的优先级高于音量 / 亮度等临时提示，避免刚出现就被顶掉
- **极简细边**：右键灵动岛或托盘图标，勾选「收起时显示极简细边」。收起后在吸附边只留 4 个逻辑像素；使用「悬停展开」时，移到细边展开，移开自动收回。4 像素太窄容易擦边判不到，悬停判定实际朝屏幕内侧放宽了 6 像素，贴边偏几像素也能稳定展开；若收起动画还没走完就把鼠标移回来，剩余行程会换成更硬的弹簧，保证每一次都能看到完整的弹开动作
- **音乐**：支持网易云音乐、QQ 音乐、Spotify 和浏览器。优先显示网易云带时间轴的歌词及翻译，未匹配到时从 LRCLIB 查找同步歌词。
- **主页**：播放控制、展开方式、可穿透、静音、实时字幕、应用启动器
- **消息**：QQ / 微信 / 邮件提醒（读取 Windows 通知与任务栏闪烁）；Toast 正文只在本机内存中用于悬停预览，不上传、不写日志。任务栏闪烁本身不含正文时会明确提示
- **天气**：省 / 市 / 区县多地点天气，中文搜索可列出城市下级区县，按所选区县的中心坐标显示逐小时与 5 天预报（默认 Open-Meteo，无需 Key；内置中国三级行政区划离线索引，国外城市使用在线地理编码）
- **控制**：音量、亮度、WLAN、蓝牙（不读取 Wi-Fi 名称，因此不会触发 Windows 的位置访问）；检测到 Clash Verge 时显示代理控制；检测到 qBittorrent / Aria2 时显示下载器控制。下方「下载进度」卡片自动汇总浏览器（Edge / Chrome / 夸克 / Brave / 360 等）、网盘（夸克网盘、百度网盘、迅雷、其他 `.downloading` 临时文件）以及 qBittorrent / Aria2 的任务：显示文件名、来源、进度条、速度与剩余时间，点击任务打开所在文件夹；下载完成后卡片短暂标记「已完成」，收起态也会弹出完成提示。支持自动识别系统「下载」目录和各浏览器默认下载目录，`downloads.dirs` 可追加其他目录
- **剪贴板**：最近 10 条文字 / 图片，点击复制
- **文件 / 文本暂存**：把本地文件、文件夹或文本拖到 Wisland 任意位置即可收纳，拖入后自动展开到暂存页并切到对应标签（文件 / 文本），不用再手动翻页。文件卡片只保存图标与原始路径，双击打开，拖到其他位置时请求复制而不移动原文件；文本卡片可直接编辑、复制或通过顶部把手拖出，拖出后仍保留。卡片保存在本机 `data/stash.json`，关闭应用或重启后恢复，只有点右侧 ✕ 才删除；原路径暂时失效时卡片也不会被自动清除
- **翻译**：源语言自动检测或手动选择，支持简繁中文、英、日、韩、法、德、西、俄等 14 种目标语言；实时字幕支持自动识别及中、英、日、韩、粤语，译文语言独立选择。日语查词、单词本和 Anki 同步仅在日语文本上启用
- **主题**：深色 / 浅色 / 胭脂撞色 / 晴空渐变

操作：悬停展开——没有未读消息时打开**主页**，有未读消息时直接落到**消息页**；**把鼠标移到顶部导航的某个图标上就会立刻切到那一页**，不用点击、不用停留；鼠标离开收起；**双击**灵动岛切换「长关」（不再自动展开）；右键打开菜单（主题、展开方式、可穿透、编辑配置等）。切页时页面会从下方轻轻弹入，导航底块用弹簧滑到新位置。

- **跨屏拖动**：从收起的胶囊或展开后的导航栏空白处按住拖动，在目标显示器上松手。灵动岛记住显示器、吸附边和位置。
- **显示页面**：右键灵动岛或托盘图标，打开「显示页面」勾选要保留的标签，取消勾选后会从导航栏隐藏。
- **唤醒窗口**：右键托盘图标，选择「唤醒灵动岛」或在「唤醒应用窗口」里选择任务栏窗口。已缩到托盘的应用可在 `apps.restore_hotkey` 配置进程名和该应用的显示窗口热键。

## 可选设置

配置文件是 `config.json`（首次启动自动生成；右键灵动岛 → 编辑配置，改完后右键 → 重新加载配置）。

| 功能 | 需要什么 |
| --- | --- |
| 文本翻译、实时字幕的译文 | 无需设置：优先使用 Edge / Bing 免费翻译接口（热连接约 0.2 秒），失败时自动回退 MyMemory（匿名约 5000 字符/天）；语言对为 `translate.source_lang` / `translate.target_lang` |
| 实时字幕的语音识别 | 无需设置：第一次点「开始聆听」会按 `live.asr.language` 下载模型；日语 Parakeet 约 630 MB，自动 / 中 / 英 / 韩 / 粤语 SenseVoice 压缩包约 163 MB（解压后约 240 MB）。支持断点续传与镜像回退 |
| 实时字幕的译文语言 | `live.translate.target_lang`，默认简体中文，下一句起生效 |
| 点词查词的词典 | 在安装目录运行 `.\runtime\python.exe scripts\download_models.py --dict`；源码版使用 `.\.venv\Scripts\python.exe scripts\download_models.py --dict` |
| 天气用 OpenWeather | `weather.api_key`（留空则使用 Open-Meteo） |
| 邮件未读提醒（不开 Thunderbird） | `mail.imap` 里填 IMAP 授权码 |
| 同步到 Anki | 安装 Anki 插件 AnkiConnect |
| 浏览器 / 网盘下载进度 | 自动监视 Edge / Chrome / 夸克等 Chromium 浏览器的下载记录和系统「下载」目录里的临时文件；下载目录不在默认位置时把路径加到 `downloads.dirs` |

## 常见问题

- **展开动画想更快 / 更弹**：`config.json → island.expand_duration_ms`（毫秒，默认 500）和 `island.expand_bounce`（0 = 到位就停，0.4 ≈ 7% 回弹，0.9 很弹）；`island.msg_preview` / `msg_preview_s` 控制新消息预览与停留时长。
- **运行中突然闪退（无报错）**：先确认 Python 版本（`.\.venv\Scripts\python.exe --version`）。若为 3.14.0–3.14.4，请升级到 Python 3.14.5 或更新版本后重新运行 `setup.bat`（`.venv` 会自动使用新补丁版）。这几个早期 3.14 版本的增量式 GC 会在扫描对象时偶发触发 `0xc0000005`；新版程序在旧补丁版上也会自动关闭循环 GC 兜底，并在 `data\crash.log` 记录 `GC-SAFEGUARD`。
- **双击 vbs 报错 80070002 / 没反应 / No module named 'PySide6'**：依赖没装进 `.venv`，运行 `setup.bat`（不要用全局的 `pip install`）；还不行就删掉 `.venv` 文件夹再运行一次。日志在 `data\wisland.log`。
- **实时字幕没反应**：第一次使用要先下载模型，按钮旁会显示下载进度；下载失败时检查网络 / 代理后再点一次，会接着下载。译文由免费接口提供，网络异常时会显示提示，原文仍会照常显示。识别语言在「实时字幕」页切换，切换模型会自动使用对应模型。
- **setup.bat 提示找不到 Python**：装 Python 时没勾选 Add to PATH；重新运行安装程序选 Modify 勾上即可。
- **没显示正在播放 / 没有歌词**：网易云无需设置（读取它的本地日志）；QQ 音乐需在 设置 → 常规设置 中勾选「显示系统媒体传输控制(SMTC)」。没有接入系统媒体控件的播放器，播放按钮会改发键盘媒体键。同步歌词取决于网易云和 LRCLIB 是否收录了匹配版本。
- **不想自动切到音乐 / 不要歌词**：`config.json → media.auto_show` / `media.lyrics` 改为 false。
- **蓝牙磁贴是灰色**：电脑没有蓝牙适配器或驱动不支持系统开关，点击会打开系统蓝牙设置。
- **热键无效**：可能被其他软件占用，在 `config.json → hotkeys` 里改。

## 效果图

<p align="center">
<img src="docs/compact_clock.png" height="56">&nbsp;
<img src="docs/compact_music.png" height="56">
</p>

<p align="center"><img src="docs/subtitles.png" width="600"></p>

<p align="center">
<img src="docs/theme_light.png" width="280">
<img src="docs/theme_rouge.png" width="280">
<img src="docs/theme_sky.png" width="280">
</p>

---

## 来源与致谢

- **原项目**：[AsamiAkito/wisland](https://github.com/AsamiAkito/wisland)，作者 [AsamiAkito](https://github.com/AsamiAkito) 及 wisland contributors，MIT License（Copyright (c) 2026 wisland contributors，完整许可见 [LICENSE](LICENSE)）。
- **本仓库**：[null1210/wisland](https://github.com/null1210/wisland)，在原项目基础上进行了二改，包括液态玻璃主题、多邮箱提醒、微信消息预览、文件传输暂存、下载进度联动、免费翻译、移除股票 / 用量页面及稳定性修复等。修改说明与完整声明见 [NOTICE.md](NOTICE.md)。
- 实时字幕与单词本流水线移植自 [YishengTranslator-White](https://github.com/kayson-39/YishengTranslator-White)（MIT，Copyright (c) 2026 kayson-39，见 [wisland/live/LICENSE-YishengTranslator.txt](wisland/live/LICENSE-YishengTranslator.txt)）。
- 多语言识别使用 SenseVoice；中国省市区县索引提取自 [AreaCity-JsSpider-StatsGov](https://github.com/xiangyuecn/AreaCity-JsSpider-StatsGov) 的开源三级中心坐标数据（版本 2025.251231.260403，仅保留名称、层级与中心点）。

MIT License.
