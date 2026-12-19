# 来源与许可声明 / Attribution Notice

本项目是开源项目 **Wisland** 的二改版本，并非原创项目。

## 原项目

- 项目名称：Wisland
- 原项目仓库：<https://github.com/AsamiAkito/wisland>
- 原作者：AsamiAkito 及 wisland contributors
- 原项目许可证：MIT License
- 原项目版权声明：Copyright (c) 2026 wisland contributors（完整许可文本见根目录 [LICENSE](LICENSE)）

## 本二改仓库

- 仓库地址：<https://github.com/null1210/wisland>
- 维护者：null1210
- 修改说明：基于原项目进行的二改，包含液态玻璃主题、多邮箱提醒、微信消息预览（含免打扰过滤）、文件传输暂存、浏览器 / 网盘下载进度联动、免费翻译、移除股票与用量页面，以及稳定性和交互修复等。
- Rust 原生重写版：仓库内 `wisland-rs/` 是基于同一设计、用 Rust（wgpu + winit + Win32 分层窗口）重写的 Windows 原生核心版，同样沿用 MIT License，详见 [wisland-rs/README.md](wisland-rs/README.md)。

## 第三方组件与数据致谢

- **YishengTranslator-White**：实时字幕与单词本流水线移植自 <https://github.com/kayson-39/YishengTranslator-White>，MIT License，Copyright (c) 2026 kayson-39；许可全文见 [wisland/live/LICENSE-YishengTranslator.txt](wisland/live/LICENSE-YishengTranslator.txt)。
- **SenseVoice**：多语言语音识别模型。
- **AreaCity-JsSpider-StatsGov**：中国省市区县三级中心坐标索引提取自 <https://github.com/xiangyuecn/AreaCity-JsSpider-StatsGov> 的开源数据（版本 2025.251231.260403，仅保留名称、层级与中心点）。

## 许可证

本仓库继续沿用 MIT License，完整条款见 [LICENSE](LICENSE)。原项目的版权声明与许可声明随本仓库一并保留。