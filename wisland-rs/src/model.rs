use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ───────────────────────── 通用 ─────────────────────────

pub fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn data_dir() -> PathBuf {
    let env_dir = std::env::var("WISLAND_RS_DATA").ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let p = resolve_data_dir(exe_dir.as_deref(), env_dir.as_deref());
    let _ = fs::create_dir_all(&p);
    p
}

/// 数据目录解析（纯函数，便于测试）：
/// 1. 显式 `WISLAND_RS_DATA` 优先（启动器 / 测试可指定）；
/// 2. 开发仓库布局 `.../wisland-rs/target/{release,debug}/wisland-rs.exe`：若上级 `wisland-rs/data/config.json`
///    已存在则沿用 `wisland-rs/data`，避免直接双击 exe 与 VBS 启动读到两份不同配置；
/// 3. 其余情况固定用 exe 同级 `data\`，不再依赖 `current_dir()`（安装版自动更新后直接拉起 exe 时
///    工作目录可能变成 system32 或临时目录，会导致读不到原来的 config.json 而丢失设置与定位）。
fn resolve_data_dir(exe_dir: Option<&Path>, env_override: Option<&str>) -> PathBuf {
    if let Some(p) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(dir) = exe_dir {
        let is_target_profile = dir
            .file_name()
            .and_then(|s| s.to_str())
            .map(|n| n == "release" || n == "debug")
            .unwrap_or(false)
            && dir
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .map(|n| n == "target")
                .unwrap_or(false);
        if is_target_profile {
            if let Some(repo_wis) = dir.parent().and_then(|p| p.parent()) {
                let cand = repo_wis.join("data");
                if cand.join("config.json").exists() {
                    return cand;
                }
            }
        }
        return dir.join("data");
    }
    PathBuf::from("data")
}

// ───────────────────────── 配置 ─────────────────────────


/// 灵动岛吸附的屏幕边缘。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Edge {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

impl Edge {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "top" => Edge::Top,
            "left" => Edge::Left,
            "right" => Edge::Right,
            _ => Edge::Bottom,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Edge::Top => "top",
            Edge::Bottom => "bottom",
            Edge::Left => "left",
            Edge::Right => "right",
        }
    }

    /// 沿边方向是否为水平（贴上下边时沿 X 滑动，贴左右边时沿 Y 滑动）。
    pub fn horizontal(self) -> bool {
        matches!(self, Edge::Top | Edge::Bottom)
    }
}

/// 截图范围：区域选择 / 当前屏幕 / 当前窗口（参考 Snow Shot 的捕获范围）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    #[default]
    Region,
    Fullscreen,
    Window,
    /// 滚动长截图：选区后自动向下滚动并拼接重叠区域
    Scroll,
}

impl CaptureMode {
    pub fn label(self) -> &'static str {
        match self {
            CaptureMode::Region => "区域",
            CaptureMode::Fullscreen => "全屏",
            CaptureMode::Window => "窗口",
            CaptureMode::Scroll => "长截图",
        }
    }
}

/// 截图保存格式（PNG 无损 / JPG 高质量有损 / WebP 无损）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
}

impl ImageFormat {
    pub fn ext(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPG",
            ImageFormat::Webp => "WebP",
        }
    }
}

/// 截图捕获滤镜预设：在复制 / 保存 / 标注前统一样式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureFilter {
    #[default]
    None,
    Warm,
    Cool,
    Mono,
    Film,
    Vintage,
    Vivid,
    Soft,
}

impl CaptureFilter {
    pub fn label(self) -> &'static str {
        match self {
            CaptureFilter::None => "原图",
            CaptureFilter::Warm => "暖调",
            CaptureFilter::Cool => "冷调",
            CaptureFilter::Mono => "黑白",
            CaptureFilter::Film => "胶片",
            CaptureFilter::Vintage => "复古",
            CaptureFilter::Vivid => "鲜艳",
            CaptureFilter::Soft => "柔和",
        }
    }
}

/// 截图 / 录屏捕获设置；所有字段带 serde 默认值，旧 config.json 缺省时自动补齐。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaptureConfig {
    /// 截图范围
    #[serde(default)]
    pub shot_mode: CaptureMode,
    /// 截图延时（秒）：0 / 3 / 5 / 10
    #[serde(default)]
    pub shot_delay_secs: u8,
    /// 截图后复制到剪贴板
    #[serde(default = "default_true")]
    pub shot_copy: bool,
    /// 截图后自动保存文件
    #[serde(default = "default_true")]
    pub shot_save: bool,
    /// 截图文件格式
    #[serde(default)]
    pub shot_format: ImageFormat,
    /// 截图保存目录；None = 系统「图片\Screenshots」
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_dir: Option<String>,
    /// 截图完成后打开标注编辑器（矩形 / 椭圆 / 箭头 / 文字 / 序号 / 高亮 / 马赛克等）
    #[serde(default = "default_true")]
    pub shot_annotate: bool,
    /// 截图滤镜预设（作用于保存、复制、标注预览、长截图与拼接截图）
    #[serde(default)]
    pub shot_filter: CaptureFilter,
    /// 滤镜强度（百分比）：25 / 50 / 75 / 100
    #[serde(default = "default_filter_strength")]
    pub shot_filter_strength: u8,
    /// 暗角强度：0 关闭 / 1 轻 / 2 中 / 3 强
    #[serde(default)]
    pub shot_vignette: u8,
    /// 胶片颗粒强度：0 关闭 / 1 轻 / 2 中 / 3 强
    #[serde(default)]
    pub shot_grain: u8,
    /// 录屏时开启系统声音
    #[serde(default = "default_true")]
    pub rec_system_audio: bool,
    /// 录屏时开启麦克风
    #[serde(default)]
    pub rec_mic: bool,
    /// 打开录屏选区前的延时（秒）：0 / 3 / 5 / 10
    #[serde(default)]
    pub rec_delay_secs: u8,
    /// 录屏保存后自动归入 rec_dir
    #[serde(default = "default_true")]
    pub rec_collect: bool,
    /// 录屏保存目录；None = 系统「视频\屏幕录制」
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rec_dir: Option<String>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            shot_mode: CaptureMode::Region,
            shot_delay_secs: 0,
            shot_copy: true,
            shot_save: true,
            shot_format: ImageFormat::Png,
            shot_dir: None,
            shot_annotate: true,
            shot_filter: CaptureFilter::None,
            shot_filter_strength: 100,
            shot_vignette: 0,
            shot_grain: 0,
            rec_system_audio: true,
            rec_mic: false,
            rec_delay_secs: 0,
            rec_collect: true,
            rec_dir: None,
        }
    }
}

impl CaptureConfig {
    /// 将延时与目录字段规整到 UI 可表示的范围。
    pub fn normalize(&mut self) {
        self.shot_delay_secs = normalize_delay(self.shot_delay_secs);
        self.rec_delay_secs = normalize_delay(self.rec_delay_secs);
        self.shot_dir = self
            .shot_dir
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.rec_dir = self
            .rec_dir
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.shot_filter_strength = match self.shot_filter_strength {
            0..=37 => 25,
            38..=62 => 50,
            63..=87 => 75,
            _ => 100,
        };
        self.shot_vignette = self.shot_vignette.min(3);
        self.shot_grain = self.shot_grain.min(3);
    }
}

fn default_filter_strength() -> u8 {
    100
}

impl CaptureConfig {
    pub fn has_filter(&self) -> bool {
        self.shot_filter != CaptureFilter::None || self.shot_vignette > 0 || self.shot_grain > 0
    }
}

pub fn normalize_delay(v: u8) -> u8 {
    match v {
        0 => 0,
        1..=4 => 3,
        5..=7 => 5,
        _ => 10,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_pos")]
    pub pos: f64, // 当前吸附边上的位置比例
    #[serde(default = "default_edge")]
    pub edge: String,
    #[serde(default)]
    pub pinned: bool, // 常驻展开
    /// 收起态天气动效（雨/雪/烧角/云/灯笼）开关，默认开启
    #[serde(default = "default_true")]
    pub weather_fx: bool,
    /// 原点（“回原点”按钮回到的位置）；对齐旧版 config.json 的 island.home.pos
    #[serde(default)]
    pub home_pos: Option<f64>,
    /// 原点所在边（旧配置缺失时按底边处理）
    #[serde(default)]
    pub home_edge: Option<String>,
    /// 是否启用手动指定天气地点/坐标（默认 false = 每次自动定位跟随当前位置；只有用户明确手动指定时才为 true）
    #[serde(default)]
    pub weather_manual: bool,
    /// 手动指定天气地点时的区县名；`weather_manual = false` 时忽略并清空
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather_place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather_lon: Option<f64>,
    /// 截图 / 录屏捕获设置（缺省字段自动取默认值，兼容旧配置）
    #[serde(default)]
    pub capture: CaptureConfig,
}

fn default_pos() -> f64 {
    0.5
}
fn default_edge() -> String {
    "bottom".into()
}
fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pos: 0.5,
            edge: "bottom".into(),
            pinned: false,
            weather_fx: true,
            home_pos: None,
            home_edge: None,
            weather_manual: false,
            weather_place: None,
            weather_lat: None,
            weather_lon: None,
            capture: CaptureConfig::default(),
        }
    }
}

/// 默认数据目录为 <项目>/wisland-rs/data；若在此位置，返回上一级 Python 版项目根目录 <项目>。
fn legacy_python_root(dir: &Path) -> Option<PathBuf> {
    let p = dir.parent()?;
    if p.file_name()?.to_str()? == "wisland-rs" {
        return p.parent().map(Path::to_path_buf);
    }
    None
}

fn legacy_home_pos(legacy: &Path) -> Option<f64> {
    let text = fs::read_to_string(legacy).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let island = v.get("island").unwrap_or(&v);
    island
        .get("home")
        .and_then(|h| h.get("pos"))
        .and_then(|x| x.as_f64())
        .map(|p| p.clamp(0.0, 1.0))
}

fn legacy_home_edge(legacy: &Path) -> Option<String> {
    let text = fs::read_to_string(legacy).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let island = v.get("island").unwrap_or(&v);
    island
        .get("home")
        .and_then(|h| h.get("edge"))
        .and_then(|x| x.as_str())
        .map(|s| Edge::parse(s).as_str().to_string())
}

impl Config {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("config.json");
        // 首次运行：尝试继承 Python 版配置里的位置与展开方式
        if !path.exists() {
            if let Some(legacy) = legacy_python_root(dir).map(|r| r.join("config.json")) {
                if legacy.exists() {
                    if let Ok(text) = fs::read_to_string(&legacy) {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                            let mut cfg = Config::default();
                            let island = v.get("island").unwrap_or(&v);
                            if let Some(edge) = island.get("edge").and_then(|x| x.as_str()) {
                                cfg.edge = Edge::parse(edge).as_str().to_string();
                            }
                            if let Some(pos) = island.get("pos").and_then(|x| x.as_f64()) {
                                cfg.pos = pos;
                            }
                            cfg.home_pos = island
                                .get("home")
                                .and_then(|h| h.get("pos"))
                                .and_then(|x| x.as_f64())
                                .map(|p| p.clamp(0.0, 1.0));
                            cfg.home_edge = island
                                .get("home")
                                .and_then(|h| h.get("edge"))
                                .and_then(|x| x.as_str())
                                .map(|e| Edge::parse(e).as_str().to_string());
                            cfg.pinned = island
                                .get("expand_mode")
                                .and_then(|x| x.as_str())
                                .map(|s| s == "always")
                                .or_else(|| island.get("pinned").and_then(|x| x.as_bool()))
                                .unwrap_or(false);
                            if cfg.home_pos.is_none() {
                                cfg.home_pos = Some(cfg.pos.clamp(0.0, 1.0));
                            }
                            cfg.capture.normalize();
                            return cfg;
                        }
                    }
                }
            }
        }
        let mut cfg = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Config>(&s).ok())
            .unwrap_or_default();
        if cfg.home_edge.is_none() {
            if let Some(legacy) = legacy_python_root(dir).map(|r| r.join("config.json")) {
                if legacy.exists() {
                    cfg.home_edge = legacy_home_edge(&legacy);
                }
            }
        }
        if cfg.home_pos.is_none() {
            if let Some(legacy) = legacy_python_root(dir).map(|r| r.join("config.json")) {
                if legacy.exists() {
                    cfg.home_pos = legacy_home_pos(&legacy);
                }
            }
        }
        if cfg.home_edge.is_none() {
            cfg.home_edge = Some(cfg.edge.clone());
        }
        if cfg.home_pos.is_none() {
            cfg.home_pos = Some(cfg.pos.clamp(0.0, 1.0));
        }
        // 旧版本/测试可能往 config.json 写过固定的 weather_lat/lon/place（如把潞州区写死），
        // 未显式开启 weather_manual 时一律清除，恢复自动定位，避免人搬走了还一直显示旧区县。
        if !cfg.weather_manual {
            cfg.weather_place = None;
            cfg.weather_lat = None;
            cfg.weather_lon = None;
        }
        cfg.capture.normalize();
        cfg
    }

    pub fn save(&self, dir: &Path) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = fs::write(dir.join("config.json"), s);
        }
    }
}

// ───────────────────────── 暂存 ─────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StashItem {
    pub id: u64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub time: f64,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StashFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    items: Vec<StashItem>,
}

fn default_version() -> u32 {
    1
}

pub struct Stash {
    pub items: Vec<StashItem>,
    path: PathBuf,
    dirty: bool,
    last_save: f64,
}

impl Stash {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("stash.json");
        // 首次运行：迁移 Python 版暂存数据（仅复制，不改动原文件）
        if !path.exists() {
            if let Some(legacy) = legacy_python_root(dir).map(|r| r.join("data").join("stash.json")) {
                if legacy.exists() {
                    let _ = fs::copy(&legacy, &path);
                }
            }
        }
        let mut sf = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<StashFile>(&s).ok())
            .unwrap_or(StashFile {
                version: 1,
                items: Vec::new(),
            });
        // 修复 kind 为空但带 path/text 的旧数据
        for it in &mut sf.items {
            if it.kind.is_empty() {
                if !it.path.is_empty() {
                    it.kind = "file".into();
                } else {
                    it.kind = "text".into();
                }
            }
        }
        Self {
            items: sf.items,
            path,
            dirty: false,
            last_save: 0.0,
        }
    }

    fn path_key(p: &str) -> String {
        let abs = std::path::absolute(Path::new(p)).unwrap_or_else(|_| PathBuf::from(p));
        abs.to_string_lossy().replace('/', "\\").to_lowercase()
    }

    pub fn add_paths<I: IntoIterator<Item = PathBuf>>(&mut self, paths: I) -> usize {
        let mut added = 0;
        let mut next_id = self.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        let mut new_items = Vec::new();
        for p in paths {
            let s = p.to_string_lossy().to_string();
            if s.is_empty() {
                continue;
            }
            let key = Self::path_key(&s);
            if let Some(existing) = self.items.iter().find(|i| {
                i.kind == "file" && Self::path_key(&i.path) == key
            }) {
                // 已存在：稍后移到最前
                let _ = existing;
                continue;
            }
            if new_items.iter().any(|i: &StashItem| {
                i.kind == "file" && Self::path_key(&i.path) == key
            }) {
                continue;
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| s.clone());
            let is_dir = p.is_dir();
            new_items.push(StashItem {
                id: next_id,
                kind: "file".into(),
                time: now_unix(),
                path: s,
                name,
                is_dir,
                text: String::new(),
            });
            next_id += 1;
            added += 1;
        }
        if added > 0 {
            // 去重：删除旧重复，再把新条目置顶
            let new_keys: Vec<String> = new_items
                .iter()
                .filter(|i| i.kind == "file")
                .map(|i| Self::path_key(&i.path))
                .collect();
            self.items.retain(|i| {
                !(i.kind == "file" && new_keys.contains(&Self::path_key(&i.path)))
            });
            new_items.reverse();
            new_items.extend(std::mem::take(&mut self.items));
            self.items = new_items;
            self.dirty = true;
            self.flush(now_unix());
        }
        added
    }

    #[allow(dead_code)]
    pub fn add_text(&mut self, text: String) -> bool {
        let text = text.trim().to_string();
        if text.is_empty() {
            return false;
        }
        let next_id = self.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        self.items.insert(
            0,
            StashItem {
                id: next_id,
                kind: "text".into(),
                time: now_unix(),
                path: String::new(),
                name: truncate_chars(&text, 32),
                is_dir: false,
                text,
            },
        );
        self.dirty = true;
        self.flush(now_unix());
        true
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.id != id);
        if self.items.len() != before {
            self.dirty = true;
            self.flush(now_unix());
            true
        } else {
            false
        }
    }

    pub fn tick(&mut self) {
        if self.dirty && now_unix() - self.last_save > 0.35 {
            self.flush(now_unix());
        }
    }

    pub fn flush(&mut self, now: f64) {
        if !self.dirty {
            return;
        }
        let sf = StashFile {
            version: 1,
            items: self.items.clone(),
        };
        if let Ok(s) = serde_json::to_string_pretty(&sf) {
            let tmp = self.path.with_extension("json.tmp");
            if fs::write(&tmp, s).is_ok() {
                let _ = fs::rename(&tmp, &self.path);
            }
        }
        self.dirty = false;
        self.last_save = now;
    }
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

// ───────────────────────── 下载监视 ─────────────────────────

#[derive(Clone, Debug)]
pub struct DownloadItem {
    pub name: String,
    #[allow(dead_code)]
    pub source: String,
    pub received: u64,
    pub total: u64,
    pub speed: f64, // bytes/s
    pub active: bool,
    pub updated: std::time::Instant,
}

#[derive(Clone, Default)]
pub struct Downloads {
    pub items: Vec<DownloadItem>,
    pub version: u64,
}

const CHROME_EPOCH_OFFSET: f64 = 11644473600.0;
const PARTIAL_SUFFIXES: &[(&str, &str)] = &[
    (".baiduyun.p.downloading", "百度网盘"),
    (".baiduyun.downloading", "百度网盘"),
    (".bdpart", "百度网盘"),
    (".crdownload", "浏览器"),
    (".download", "浏览器"),
    (".downloading", "网盘"),
    (".xltd", "迅雷"),
    (".bc!", "BT 下载"),
    (".part", "下载器"),
];

struct TempTrack {
    size: u64,
    last_time: f64,
    speed: f64,
}

pub struct DownloadMonitor {
    #[allow(dead_code)]
    pub shared: Arc<Mutex<Downloads>>,
    stop: Arc<AtomicBool>,
}

impl DownloadMonitor {
    pub fn start(shared: Arc<Mutex<Downloads>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let shared2 = shared.clone();
        std::thread::spawn(move || {
            let mut version = 0u64;
            let mut temp: HashMap<String, TempTrack> = HashMap::new();
            let mut completed: Vec<(DownloadItem, f64)> = Vec::new();
            loop {
                if stop2.load(Ordering::Relaxed) {
                    break;
                }
                let now = now_unix();
                let now_inst = std::time::Instant::now();
                let mut items: Vec<DownloadItem> = Vec::new();

                // 0) 演示模式（WISLAND_RS_DEMO=1）
                if std::env::var("WISLAND_RS_DEMO").is_ok() {
                    let t = now;
                    let p1 = ((t * 0.07).sin() * 0.5 + 0.5) * 0.75 + 0.12;
                    let p2 = ((t * 0.045 + 1.7).sin() * 0.5 + 0.5) * 0.55 + 0.08;
                    items.push(DownloadItem {
                        name: "Blender-4.5.3-windows-x64.msi".into(),
                        source: "浏览器".into(),
                        received: (p1 * 286.0 * 1024.0 * 1024.0) as u64,
                        total: (286.0 * 1024.0 * 1024.0) as u64,
                        speed: 5.6 * 1024.0 * 1024.0,
                        active: true,
                        updated: now_inst,
                    });
                    items.push(DownloadItem {
                        name: "工业数字孪生资料合集.zip".into(),
                        source: "百度网盘".into(),
                        received: (p2 * 1.42 * 1024.0 * 1024.0 * 1024.0) as u64,
                        total: (1.42 * 1024.0 * 1024.0 * 1024.0) as u64,
                        speed: 1.8 * 1024.0 * 1024.0,
                        active: true,
                        updated: now_inst,
                    });
                }

                // 1) Chromium 系浏览器的 History 数据库
                let mut seen_names: Vec<String> = Vec::new();
                for (idx, root) in browser_roots().iter().enumerate() {
                    if let Ok(found) = scan_chromium_history(root, idx, now) {
                        for it in found {
                            if !seen_names.contains(&it.name) {
                                seen_names.push(it.name.clone());
                                let mut it = it;
                                it.updated = now_inst;
                                items.push(it);
                            }
                        }
                    }
                }

                // 2) 下载目录中的临时文件
                let dl_dir = downloads_dir();
                let mut current_paths: Vec<String> = Vec::new();
                if let Ok(rd) = fs::read_dir(&dl_dir) {
                    for ent in rd.flatten() {
                        let path = ent.path();
                        if !path.is_file() {
                            continue;
                        }
                        let fname = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let lower = fname.to_lowercase();
                        let matched = PARTIAL_SUFFIXES
                            .iter()
                            .find(|(suf, _)| lower.ends_with(suf));
                        let Some((suf, source)) = matched else { continue };
                        let key = path.to_string_lossy().to_lowercase();
                        let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                        let tr = temp.entry(key.clone()).or_insert(TempTrack {
                            size,
                            last_time: now,
                            speed: 0.0,
                        });
                        let dt = (now - tr.last_time).max(0.05);
                        if size >= tr.size {
                            let inst = (size - tr.size) as f64 / dt;
                            tr.speed = if tr.speed <= 0.0 {
                                inst
                            } else {
                                tr.speed * 0.65 + inst * 0.35
                            };
                        } else {
                            tr.speed = 0.0;
                        }
                        tr.size = size;
                        tr.last_time = now;
                        current_paths.push(key);
                        let name = fname
                            .strip_suffix(suf)
                            .unwrap_or(&fname)
                            .to_string();
                        if !items.iter().any(|i| i.name == name) {
                            items.push(DownloadItem {
                                name,
                                source: source.to_string(),
                                received: size,
                                total: 0,
                                speed: tr.speed,
                                active: true,
                                updated: now_inst,
                            });
                        }
                    }
                }
                // 临时文件消失 → 认为完成，展示数秒
                let gone: Vec<String> = temp
                    .keys()
                    .filter(|k| !current_paths.contains(k))
                    .cloned()
                    .collect();
                for key in gone {
                    if let Some(tr) = temp.remove(&key) {
                        let p = PathBuf::from(&key);
                        let fname = p
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        for (suf, source) in PARTIAL_SUFFIXES {
                            if let Some(stripped) = fname.strip_suffix(suf) {
                                let it = DownloadItem {
                                    name: stripped.to_string(),
                                    source: source.to_string(),
                                    received: tr.size,
                                    total: tr.size,
                                    speed: 0.0,
                                    active: false,
                                    updated: now_inst,
                                };
                                completed.push((it, now + 7.0));
                                break;
                            }
                        }
                    }
                }
                completed.retain(|(_, until)| *until > now);
                for (it, _) in &completed {
                    if !items.iter().any(|x| x.name == it.name) {
                        items.push(it.clone());
                    }
                }

                // 活跃任务排前面
                items.sort_by(|a, b| b.active.cmp(&a.active));
                items.truncate(8);

                version += 1;
                if let Ok(mut guard) = shared2.lock() {
                    let summary_changed = summary(&guard.items) != summary(&items);
                    guard.items = items;
                    if summary_changed {
                        guard.version = version;
                    } else {
                        guard.version = version;
                    }
                }
                std::thread::sleep(Duration::from_millis(1100));
            }
        });
        Self { shared, stop }
    }
}

impl Drop for DownloadMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn summary(items: &[DownloadItem]) -> String {
    items
        .iter()
        .map(|i| format!("{}:{}:{}", i.name, i.received, i.active))
        .collect::<Vec<_>>()
        .join("|")
}

fn browser_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        for rel in [
            "Microsoft\\Edge\\User Data",
            "Google\\Chrome\\User Data",
            "Quark\\User Data",
            "BraveSoftware\\Brave-Browser\\User Data",
            "360se6\\User Data",
            "Tencent\\QQBrowser\\User Data",
            "Vivaldi\\User Data",
        ] {
            roots.push(base.join(rel));
        }
    }
    if let Ok(ap) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(ap).join("Opera Software\\Opera Stable"));
    }
    roots
}

fn scan_chromium_history(root: &Path, idx: usize, now: f64) -> Result<Vec<DownloadItem>, ()> {
    if !root.exists() {
        return Err(());
    }
    let mut candidates = vec![root.join("History"), root.join("Default\\History")];
    if let Ok(rd) = fs::read_dir(root.join("Default")) {
        let _ = rd;
    }
    if let Ok(rd) = fs::read_dir(root) {
        for ent in rd.flatten() {
            let p = ent.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_string());
            if let Some(n) = name {
                if n.starts_with("Profile ") && p.is_dir() {
                    let h = p.join("History");
                    if h.exists() {
                        candidates.push(h);
                    }
                }
            }
        }
    }
    let now_chrome = ((now + CHROME_EPOCH_OFFSET) * 1_000_000.0) as i64;
    let recent_chrome = ((now - 25.0 + CHROME_EPOCH_OFFSET) * 1_000_000.0) as i64;
    for (ci, hist) in candidates.iter().enumerate() {
        if !hist.exists() {
            continue;
        }
        let tmp_dir = std::env::temp_dir().join("wisland-rs-history");
        let _ = fs::create_dir_all(&tmp_dir);
        let tmp = tmp_dir.join(format!("{idx}-{ci}.sqlite"));
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(tmp.with_extension("sqlite-wal"));
        if fs::copy(hist, &tmp).is_err() {
            continue;
        }
        let wal = PathBuf::from(format!("{}-wal", hist.to_string_lossy()));
        if wal.exists() {
            let _ = fs::copy(&wal, tmp.with_extension("sqlite-wal"));
        }
        let conn = rusqlite::Connection::open_with_flags(
            &tmp,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        );
        let Ok(conn) = conn else { continue };
        let mut out = Vec::new();
        let stmt = conn.prepare(
            "SELECT COALESCE(target_path, current_path, ''), COALESCE(current_path, target_path, ''),
                    COALESCE(received_bytes,0), COALESCE(total_bytes,0), COALESCE(state,0),
                    COALESCE(start_time,0), COALESCE(end_time,0)
             FROM downloads
             WHERE state = 0 OR (state = 1 AND end_time > ?1)
             ORDER BY start_time DESC LIMIT 6",
        );
        let Ok(mut stmt) = stmt else { continue };
        let rows = stmt.query_map([recent_chrome], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        });
        let _ = now_chrome;
        if let Ok(rows) = rows {
            for r in rows.flatten() {
                let (target, current, received, total, state, _start, _end) = r;
                let path = if !current.is_empty() && Path::new(&current).exists() {
                    current
                } else {
                    target
                };
                let name = Path::new(&path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if name.is_empty() || name == "." {
                    continue;
                }
                out.push(DownloadItem {
                    name,
                    source: "浏览器".into(),
                    received: received.max(0) as u64,
                    total: total.max(0) as u64,
                    speed: 0.0,
                    active: state == 0,
                    updated: std::time::Instant::now(),
                });
            }
        }
        let _ = fs::remove_file(&tmp);
        return Ok(out);
    }
    Err(())
}

pub fn downloads_dir() -> PathBuf {
    // 先读注册表里的用户下载目录（支持被迁移过的下载文件夹）
    if let Some(p) = registry_downloads_dir() {
        if p.exists() {
            return p;
        }
    }
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join("Downloads")
}

fn registry_downloads_dir() -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
    let sub = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders");
    let val = to_wide("{374DE290-123F-4565-9164-39C4925E467B}");
    let mut buf = [0u16; 520];
    let mut size = (buf.len() * 2) as u32;
    unsafe {
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        );
        if r.is_err() {
            return None;
        }
    }
    let len = (size as usize / 2).min(buf.len());
    let mut s = String::from_utf16_lossy(&buf[..len]);
    while s.ends_with('\0') {
        s.pop();
    }
    // 展开 %USERPROFILE% 类环境变量
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(j) = chars[i + 1..].iter().position(|c| *c == '%') {
                let name: String = chars[i + 1..i + 1 + j].iter().collect();
                if let Ok(v) = std::env::var(&name) {
                    out.push_str(&v);
                    i = i + j + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    if out.is_empty() {
        None
    } else {
        Some(PathBuf::from(out))
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn format_bytes(v: f64) -> String {
    if v < 1024.0 {
        format!("{:.0} B", v)
    } else if v < 1024.0 * 1024.0 {
        format!("{:.0} KB", v / 1024.0)
    } else if v < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", v / 1024.0 / 1024.0)
    } else {
        format!("{:.2} GB", v / 1024.0 / 1024.0 / 1024.0)
    }
}

#[cfg(test)]
mod data_dir_tests {
    use super::*;

    #[test]
    fn data_dir_is_stable_and_clears_stale_weather_override() {
        // 显式环境变量优先
        assert_eq!(
            resolve_data_dir(Some(Path::new("D:/Wisland")), Some("E:/custom-data")),
            PathBuf::from("E:/custom-data")
        );
        // 安装版 exe 在 D:/Wisland/wisland-rs.exe：无论 cwd 怎么变，都用 exe 同级 data
        assert_eq!(
            resolve_data_dir(Some(Path::new("D:/Wisland")), None),
            PathBuf::from("D:/Wisland/data")
        );
        // 未开启 weather_manual 时，Config::load 必须清掉旧配置里残留的固定坐标/地名
        let dir = std::env::temp_dir().join(format!(
            "wisland_cfg_manual_test_{}_{}",
            std::process::id(),
            now_unix() as u64
        ));
        let _ = fs::create_dir_all(&dir);
        fs::write(
            dir.join("config.json"),
            r#"{"pos":0.5,"edge":"top","weather_place":"潞州区","weather_lat":36.1954,"weather_lon":113.1163}"#,
        )
        .unwrap();
        let cfg = Config::load(&dir);
        assert!(!cfg.weather_manual);
        assert_eq!(cfg.weather_place, None);
        assert_eq!(cfg.weather_lat, None);
        assert_eq!(cfg.weather_lon, None);

        fs::write(
            dir.join("config.json"),
            r#"{"pos":0.5,"edge":"top","weather_manual":true,"weather_place":"上党区","weather_lat":36.12,"weather_lon":113.08}"#,
        )
        .unwrap();
        let cfg2 = Config::load(&dir);
        assert!(cfg2.weather_manual);
        assert_eq!(cfg2.weather_place.as_deref(), Some("上党区"));
        assert_eq!(cfg2.weather_lat, Some(36.12));
        let _ = fs::remove_dir_all(&dir);
    }
}
