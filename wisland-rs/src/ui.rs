use crate::anim::*;
use crate::gfx::{CoverData, GlassParams, ImageInstance, Scene, ShapeInstance, TextSpec};
use crate::lyrics::Lyrics;
use crate::media::MediaSnapshot;
use crate::model::{format_bytes, truncate_chars, DownloadItem};
use std::time::Instant;

pub const WIN_W: f32 = 900.0;
pub const WIN_H: f32 = 680.0;
pub const COMPACT_W: f32 = 190.0;
pub const COMPACT_H: f32 = 36.0;
pub const PANEL_W: f32 = 640.0;
pub const PANEL_H: f32 = 262.0;
const PANEL_X: f32 = (WIN_W - PANEL_W) * 0.5;
const PANEL_Y: f32 = WIN_H - PANEL_H;

// 液态玻璃主题色（sRGB 0..255）
const TEXT: [u8; 4] = [246, 250, 255, 255];
const TEXT2: [u8; 4] = [246, 250, 255, 188];
const TEXT3: [u8; 4] = [246, 250, 255, 140];
const DARK: [u8; 4] = [10, 22, 38, 255];
const CARD: [u8; 4] = [255, 255, 255, 30];
const CARD_HOVER: [u8; 4] = [255, 255, 255, 52];
const CARD_BORDER: [u8; 4] = [255, 255, 255, 46];
const TRACK: [u8; 4] = [255, 255, 255, 42];
const ACCENT: [u8; 4] = [128, 214, 255, 255];
const ACCENT_SOFT: [u8; 4] = [128, 214, 255, 56];
const GREEN: [u8; 4] = [128, 242, 190, 255];
const PILL_LIGHT: [u8; 4] = [255, 255, 255, 222];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Home,
    Downloads,
    Stash,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nav(Page),
    TogglePin,
    ToggleRefraction,
    Collapse,
    Quit,
    OpenDataDir,
    RemoveStash(u64),
    ActivateStash(u64),
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    SeekZone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactView {
    Clock,
    Music,
}

fn media_card_rect() -> Rect {
    Rect::new(166.0, 478.0, 218.0, 176.0)
}

// ─────────────── 顶部导航 Tab 几何与动画常量 ───────────────
const NAV_TABS: [(Page, &str); 4] = [
    (Page::Home, "主页"),
    (Page::Downloads, "下载"),
    (Page::Stash, "暂存"),
    (Page::Settings, "设置"),
];
const NAV_Y: f32 = 430.0;
const NAV_TAB_W: f32 = 64.0;
const NAV_TAB_H: f32 = 32.0;
const NAV_GAP: f32 = 4.0;
/// 悬停切页使用 0ms 定时器：进入导航图标的当帧排入，到期即执行。
const NAV_ZERO_DELAY_MS: u64 = 0;

fn page_index(page: Page) -> usize {
    match page {
        Page::Home => 0,
        Page::Downloads => 1,
        Page::Stash => 2,
        Page::Settings => 3,
    }
}

fn nav_tab_rect(index: usize) -> Rect {
    let total_w = NAV_TABS.len() as f32 * NAV_TAB_W + (NAV_TABS.len() as f32 - 1.0) * NAV_GAP;
    let start_x = PANEL_X + PANEL_W - 24.0 - total_w;
    Rect::new(
        start_x + index as f32 * (NAV_TAB_W + NAV_GAP),
        NAV_Y,
        NAV_TAB_W,
        NAV_TAB_H,
    )
}

fn mix_color(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        lerp(a[0] as f32, b[0] as f32, t).round() as u8,
        lerp(a[1] as f32, b[1] as f32, t).round() as u8,
        lerp(a[2] as f32, b[2] as f32, t).round() as u8,
        lerp(a[3] as f32, b[3] as f32, t).round() as u8,
    ]
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn format_time(sec: f32) -> String {
    let s = sec.max(0.0) as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

// ─────────────── 矢量播放控制图标（避免系统彩色 Emoji 字体） ───────────────

fn draw_pause(p: &mut Painter, cx: f32, cy: f32, w: f32, h: f32, color: [u8; 4]) {
    let gap = w * 0.85;
    p.rect(Rect::new(cx - gap * 0.5 - w, cy - h * 0.5, w, h), color, w * 0.35);
    p.rect(Rect::new(cx + gap * 0.5, cy - h * 0.5, w, h), color, w * 0.35);
}

fn draw_triangle(
    p: &mut Painter,
    x_left: f32,
    cy: f32,
    w: f32,
    h: f32,
    dir: i32,
    color: [u8; 4],
) {
    let rows = 12i32;
    let rh = h / rows as f32;
    for i in 0..rows {
        let t = (i as f32 + 0.5) / rows as f32;
        let ww = (w * (1.0 - (2.0 * t - 1.0).abs())).max(2.0);
        let y = cy - h * 0.5 + i as f32 * rh;
        let x = if dir > 0 {
            x_left
        } else {
            x_left + w - ww
        };
        p.rect(Rect::new(x, y - 0.15, ww, rh + 0.35), color, 0.5);
    }
}

fn draw_note(p: &mut Painter, cx: f32, cy: f32, s: f32, color: [u8; 4]) {
    p.rect(
        Rect::new(cx - s * 0.38, cy + s * 0.12, s * 0.46, s * 0.34),
        color,
        s * 0.17,
    );
    p.rect(
        Rect::new(cx + s * 0.02, cy - s * 0.5, s * 0.12, s * 0.72),
        color,
        s * 0.06,
    );
    p.rect(
        Rect::new(cx + s * 0.02, cy - s * 0.5, s * 0.40, s * 0.16),
        color,
        s * 0.08,
    );
}

/// 估算文本宽度（用于歌词最长句宽度与跑马灯判断，无需测量字体）
fn estimate_text_width(s: &str, size: f32) -> f32 {
    let mut w = 0.0f32;
    for c in s.chars() {
        w += if c.is_ascii() {
            if c == ' ' {
                0.32
            } else if c.is_ascii_uppercase() {
                0.66
            } else {
                0.56
            }
        } else {
            1.0
        };
    }
    w * size
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn inflate(&self, d: f32) -> Self {
        Self::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactMode {
    Clock,
    Download,
    DragOpen,
    StashTease,
    Music,
}

pub struct Ui {
    // 几何弹簧（逻辑像素）
    pub sw: Spring,
    pub sh: Spring,
    pub glass_k: Spring,
    pub compact_a: Spring,
    pub content_a: Spring,
    pub poke: Spring,
    pub box_open: Spring,
    pub page_t: Spring,
    pub nav_pill: Spring,
    nav_bounce: [Spring; 4],
    nav_hover_amt: [Spring; 4],
    nav_hover_idx: Option<usize>,
    /// 0ms 定时切页队列：记录页面与到期时间（now + 0ms），下一次调度立即执行
    pending_nav: Option<(Page, Instant)>,
    pub view_t: Spring,
    pub media_hover: Spring,

    // 收起态视图（滚轮切换 clock / music）与音乐歌词状态
    pub compact_view: CompactView,
    pub compact_w: f32,
    lyr_song_key: String,
    lyr_idx: i32,
    lyr_prev: String,
    lyr_t: f64,
    lyr_cur: String,
    lyr_is_lyric: bool,
    lyr_prev_center: bool,
    pub lyr_marquee: bool,

    // 展开状态机
    pub pinned: bool,
    pub refraction: bool,
    pub expanded_target: bool,
    pub perp_started: bool,
    pub expand_started: Option<Instant>,
    hover_since: Option<Instant>,
    leave_since: Option<Instant>,

    // 拖拽/暂存提示
    pub drag_hover: bool,
    pub drag_count: usize,
    pub stash_tease_until: Option<Instant>,
    pub stash_box_show: bool,
    pub stash_box_active: bool,
    pub stash_count: usize,

    // 页面
    pub page: Page,
    pub hover_action: Option<Action>,
    hits: Vec<(Rect, Action)>,

    pub cursor: Option<(f32, f32)>,
}

impl Ui {
    pub fn new(pinned: bool, refraction: bool) -> Self {
        // 常驻展开模式直接从展开尺寸起步，避免卡在“目标已展开但弹簧仍为胶囊尺寸”
        let (sw, sh) = if pinned { (PANEL_W, PANEL_H) } else { (COMPACT_W, COMPACT_H) };
        let (glass_k, compact_a, content_a) = if pinned { (1.0, 0.0, 1.0) } else { (0.0, 1.0, 0.0) };
        Self {
            sw: Spring::new(sw, 950.0, 0.80),
            sh: Spring::new(sh, 760.0, 0.82),
            glass_k: Spring::new(glass_k, 700.0, 0.85),
            compact_a: Spring::new(compact_a, 850.0, 1.0),
            content_a: Spring::new(content_a, 700.0, 0.95),
            poke: Spring::new(0.0, 420.0, 0.77),
            box_open: Spring::new(0.0, 520.0, 0.72),
            page_t: Spring::new(1.0, 520.0, 0.95),
            nav_pill: Spring::new(0.0, 460.0, 0.56),
            nav_bounce: std::array::from_fn(|_| Spring::new(0.0, 300.0, 0.23)),
            nav_hover_amt: std::array::from_fn(|_| Spring::new(0.0, 560.0, 0.72)),
            nav_hover_idx: None,
            pending_nav: None,
            view_t: Spring::new(1.0, 680.0, 0.95),
            media_hover: Spring::new(0.0, 260.0, 0.6),
            compact_view: CompactView::Clock,
            compact_w: COMPACT_W,
            lyr_song_key: String::new(),
            lyr_idx: -2,
            lyr_prev: String::new(),
            lyr_t: 0.0,
            lyr_cur: String::new(),
            lyr_is_lyric: false,
            lyr_prev_center: false,
            lyr_marquee: false,
            pinned,
            refraction,
            expanded_target: pinned,
            perp_started: pinned,
            expand_started: None,
            hover_since: None,
            leave_since: None,
            drag_hover: false,
            drag_count: 0,
            stash_tease_until: None,
            stash_box_show: false,
            stash_box_active: false,
            stash_count: 0,
            page: Page::Home,
            hover_action: None,
            hits: Vec::new(),
            cursor: None,
        }
    }

    pub fn body_rect(&self) -> Rect {
        let w = self.sw.x;
        let h = self.sh.x;
        Rect::new((WIN_W - w) * 0.5, WIN_H - h, w, h)
    }

    pub fn interactive_rect(&self) -> Rect {
        if self.expanded_target {
            Rect::new(PANEL_X, PANEL_Y, PANEL_W, PANEL_H).inflate(6.0)
        } else if self.drag_hover || self.box_open.x > 0.02 {
            let h = 36.0 + 80.0;
            let w = self.compact_w.max(COMPACT_W) + 48.0;
            Rect::new((WIN_W - w) * 0.5, WIN_H - h, w, h).inflate(8.0)
        } else {
            self.body_rect().inflate(10.0)
        }
    }

    pub fn tick_drag_box(&mut self) {
        if !self.expanded_target && (self.drag_hover || self.stash_box_show) {
            self.box_open.to(1.0, 560.0, 0.74);
        } else {
            self.box_open.to(0.0, 560.0, 0.88);
        }
    }

    pub fn dismiss_stash_box(&mut self) {
        self.stash_box_show = false;
        self.stash_tease_until = None;
        if self.box_open.x <= 0.02 {
            self.stash_box_active = false;
        }
    }

    pub fn begin_expand(&mut self, now: Instant) {
        if self.expanded_target {
            return;
        }
        self.expanded_target = true;
        self.stash_box_show = false;
        self.stash_box_active = false;
        self.stash_tease_until = None;
        self.box_open.to(0.0, 400.0, 0.9);
        self.perp_started = false;
        self.expand_started = Some(now);
        self.hover_since = None;
        self.leave_since = None;
        self.nav_hover_idx = None;
        self.pending_nav = None;
        for i in 0..NAV_TABS.len() {
            self.nav_hover_amt[i].to(0.0, 560.0, 0.72);
        }
        self.poke.to(0.0, 520.0, 0.95);
        self.sw.to(PANEL_W, 950.0, 0.80);
        self.compact_a.to(0.0, 900.0, 1.0);
        self.glass_k.to(1.0, 700.0, 0.85);
    }

    pub fn begin_collapse(&mut self) {
        if !self.expanded_target && self.sh.target < 40.0 {
            return;
        }
        self.expanded_target = false;
        self.perp_started = false;
        self.expand_started = None;
        self.leave_since = None;
        self.hover_since = None;
        self.nav_hover_idx = None;
        self.pending_nav = None;
        for i in 0..NAV_TABS.len() {
            self.nav_hover_amt[i].to(0.0, 560.0, 0.72);
            self.nav_bounce[i].to(0.0, 300.0, 0.23);
        }
        self.sw.to(self.compact_w, 900.0, 0.95);
        self.sh.to(COMPACT_H, 900.0, 0.95);
        self.compact_a.to(1.0, 720.0, 1.0);
        self.content_a.to(0.0, 1500.0, 1.0);
        self.glass_k.to(0.0, 760.0, 0.9);
        self.poke.to(0.0, 520.0, 0.95);
    }

    pub fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            // Q 弹切页：欠阻尼弹簧让页面淡入 + 上浮回弹一次
            self.page_t.x = 0.0;
            self.page_t.v = 0.0;
            self.page_t.to(1.0, 580.0, 0.48);
            // 导航高亮胶囊丝滑滑动并带轻微回弹
            self.nav_pill.to(page_index(page) as f32, 520.0, 0.54);
        }
    }

    /// 排入一次 0ms 定时切页（进入导航图标时调用）
    fn queue_nav_zero_delay(&mut self, page: Page, now: Instant) {
        self.pending_nav = Some((
            page,
            now + std::time::Duration::from_millis(NAV_ZERO_DELAY_MS),
        ));
    }

    /// 触发到期的切页任务（0ms 定时器：排入后下一次调度立即执行）
    fn flush_nav_zero_delay(&mut self, now: Instant) {
        if let Some((page, due)) = self.pending_nav {
            if now >= due {
                self.pending_nav = None;
                self.set_page(page);
            }
        }
    }

    pub fn on_files_hovered(&mut self, count: usize, now: Instant) {
        let was = self.drag_hover;
        self.drag_hover = true;
        self.drag_count = count;
        self.stash_box_show = false;
        self.stash_tease_until = None;
        self.hover_since = None;
        self.leave_since = None;
        if !was && self.expanded_target {
            self.set_page(Page::Stash);
            self.page_t.snap();
            self.page_t.x = 1.0;
            self.nav_pill.snap();
            self.nav_pill.x = page_index(Page::Stash) as f32;
            self.nav_hover_idx = None;
            self.pending_nav = None;
        }
        let _ = now;
    }

    pub fn on_files_left(&mut self) {
        self.drag_hover = false;
        self.drag_count = 0;
        self.box_open.to(0.0, 560.0, 0.88);
    }

    pub fn on_files_dropped(&mut self) {
        self.drag_hover = false;
        self.drag_count = 0;
        // 收起态：拖入后保持小箱子打开，展示最近暂存条目供继续拖拽
        self.stash_box_show = true;
        self.stash_box_active = true;
        self.stash_tease_until = Some(Instant::now() + std::time::Duration::from_millis(8000));
        self.tick_drag_box();
    }

    /// 每帧逻辑更新：传入光标本地坐标（逻辑像素）
    pub fn tick(
        &mut self,
        dt: f32,
        now: Instant,
        cursor_local: Option<(f32, f32)>,
        downloads: &[DownloadItem],
        stash_count: usize,
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        now_unix: f64,
    ) {
        let dt = dt.clamp(0.0, 0.05);
        self.cursor = cursor_local;
        self.stash_count = stash_count;
        let active_downloads = downloads.iter().any(|d| d.active);

        // 音乐视图宽度 & 歌词换行动画状态
        self.compact_w = self.compact_music_width(media, lyrics);
        self.update_lyric_state(now_unix, media, lyrics);
        // 主页播放卡片悬停弹簧（封面放大上浮、进度条加粗）
        let over_media = self.expanded_target
            && self.page == Page::Home
            && cursor_local
                .map(|(x, y)| media_card_rect().inflate(4.0).contains(x, y))
                .unwrap_or(false);
        self.media_hover.to(if over_media { 1.0 } else { 0.0 }, 260.0, 0.6);

        // 顶部导航：鼠标滑到哪个 Tab 上就立刻排队切页（0ms 定时器），并触发一次灵动弹跳
        let hovered_tab = if self.expanded_target && !self.drag_hover {
            cursor_local.and_then(|(x, y)| {
                (0..NAV_TABS.len()).find(|&i| nav_tab_rect(i).inflate(2.0).contains(x, y))
            })
        } else {
            None
        };
        if hovered_tab != self.nav_hover_idx {
            for i in 0..NAV_TABS.len() {
                self.nav_hover_amt[i].to(
                    if hovered_tab == Some(i) { 1.0 } else { 0.0 },
                    560.0,
                    0.72,
                );
            }
            if let Some(i) = hovered_tab {
                // 弹跳：从 1 弹回 0 的欠阻尼弹簧，先向上跳起再落地回弹
                self.nav_bounce[i].x = 1.0;
                self.nav_bounce[i].v = 0.0;
                self.nav_bounce[i].to(0.0, 300.0, 0.23);
                self.queue_nav_zero_delay(NAV_TABS[i].0, now);
            }
            self.nav_hover_idx = hovered_tab;
        }

        // 小箱子保持打开期间的计时：鼠标停在小箱子上时续期，超时后收起
        if self.stash_box_show && self.stash_count == 0 && !self.drag_hover {
            self.dismiss_stash_box();
        }
        if let Some(t) = self.stash_tease_until {
            if now >= t {
                let box_zone = Rect::new(
                    (WIN_W - (self.compact_w.max(COMPACT_W) + 46.0)) * 0.5,
                    WIN_H - (COMPACT_H + 80.0) - 8.0,
                    self.compact_w.max(COMPACT_W) + 46.0,
                    COMPACT_H + 80.0 + 10.0,
                );
                let hovering = cursor_local.map(|(x, y)| box_zone.contains(x, y)).unwrap_or(false);
                if self.stash_box_show && hovering && !self.expanded_target {
                    self.stash_tease_until = Some(now + std::time::Duration::from_secs(3));
                } else {
                    self.stash_tease_until = None;
                    self.stash_box_show = false;
                }
            }
        }

        // 悬停展开 / 离开收起判定
        if self.drag_hover {
            // 拖拽文件悬停时保持小箱子打开，不触发展开面板
            self.hover_since = None;
            self.leave_since = None;
        } else if self.pinned {
            if !self.expanded_target {
                self.begin_expand(now);
            }
            self.leave_since = None;
        } else if self.expanded_target {
            let zone = Rect::new(PANEL_X, PANEL_Y, PANEL_W, PANEL_H).inflate(10.0);
            let inside = cursor_local.map(|(x, y)| zone.contains(x, y)).unwrap_or(false);
            if inside {
                self.leave_since = None;
            } else {
                match self.leave_since {
                    None => self.leave_since = Some(now),
                    Some(t) => {
                        if now.duration_since(t).as_secs_f32() >= 0.30 {
                            self.begin_collapse();
                        }
                    }
                }
            }
        } else {
            // 暂存小箱子打开期间不触发悬停展开，避免打断拖出操作
            let box_blocking =
                self.stash_box_show || self.stash_box_active || self.box_open.x > 0.02;
            let zone = if box_blocking {
                Rect::new(-1.0e6, -1.0e6, 1.0, 1.0)
            } else {
                self.body_rect().inflate(8.0)
            };
            let inside = cursor_local.map(|(x, y)| zone.contains(x, y)).unwrap_or(false);
            if inside {
                self.poke.to(0.26, 430.0, 0.77);
                self.leave_since = None;
                match self.hover_since {
                    None => self.hover_since = Some(now),
                    Some(t) => {
                        // 短暂停留再展开：既防误触，也给收起态滚轮切换视图留出操作窗口
                        if now.duration_since(t).as_secs_f32() >= 0.22 {
                            self.begin_expand(now);
                        }
                    }
                }
            } else {
                self.hover_since = None;
                self.poke.to(0.0, 430.0, 0.95);
            }
        }

        // 拖拽小箱子形态
        self.tick_drag_box();
        if !self.expanded_target {
            if self.box_open.x > 0.01 || self.drag_hover {
                let base_w = self.compact_w.max(COMPACT_W);
                self.sw.to(base_w + 46.0 * self.box_open.x, 760.0, 0.80);
                self.sh.to(COMPACT_H + 80.0 * self.box_open.x, 540.0, 0.72);
            } else if !self.perp_started {
                // 保持收起胶囊尺寸（歌词视图会按最长一句平滑改变宽度）
                if (self.sw.target - self.compact_w).abs() > 0.1
                    || (self.sh.target - COMPACT_H).abs() > 0.1
                {
                    self.sw.to(self.compact_w, 520.0, 0.90);
                    self.sh.to(COMPACT_H, 900.0, 0.95);
                }
            }
        }

        // 两段式展开：先沿吸附边铺宽，再纵向长高
        if self.expanded_target && !self.perp_started {
            let start_w = self.compact_w.min(PANEL_W - 60.0);
            let along = ((self.sw.x - start_w) / (PANEL_W - start_w)).clamp(0.0, 1.0);
            let elapsed = self
                .expand_started
                .map(|t| now.duration_since(t).as_secs_f32())
                .unwrap_or(1.0);
            if along >= 0.42 || elapsed >= 0.24 {
                self.perp_started = true;
                self.sh.to(PANEL_H, 760.0, 0.82);
                self.content_a.to(1.0, 620.0, 0.95);
            }
        }

        // 步进所有弹簧
        self.box_open.step(dt);
        self.sw.step(dt);
        self.sh.step(dt);
        self.glass_k.step(dt);
        self.compact_a.step(dt);
        self.content_a.step(dt);
        self.poke.step(dt);
        self.page_t.step(dt);
        self.nav_pill.step(dt);
        for i in 0..NAV_TABS.len() {
            self.nav_bounce[i].step(dt);
            self.nav_hover_amt[i].step(dt);
        }
        self.view_t.step(dt);
        self.media_hover.step(dt);

        // 0ms 定时器到期：执行悬停排入的切页（当帧生效，无需点击）
        self.flush_nav_zero_delay(now);

        // 小箱子完全收起后复位状态
        if !self.stash_box_show && self.stash_box_active && !self.drag_hover && self.box_open.x <= 0.03 {
            self.stash_box_active = false;
        }
        let _ = active_downloads;
    }

    pub fn animating(&self) -> bool {
        self.sw.active()
            || self.sh.active()
            || self.glass_k.active()
            || self.compact_a.active()
            || self.content_a.active()
            || self.poke.active()
            || self.box_open.active()
            || self.page_t.active()
            || self.nav_pill.active()
            || self.nav_bounce.iter().any(|s| s.active())
            || self.nav_hover_amt.iter().any(|s| s.active())
            || self.view_t.active()
            || self.media_hover.active()
            || self.expanded_target && !self.perp_started
    }

    /// 滚轮切换收起态视图：clock <-> music（带淡入位移过渡）
    pub fn switch_compact_view(&mut self, forward: bool) {
        if self.expanded_target {
            return;
        }
        self.compact_view = match (self.compact_view, forward) {
            (CompactView::Clock, true) => CompactView::Music,
            (CompactView::Music, false) => CompactView::Clock,
            (CompactView::Clock, false) => CompactView::Music,
            (CompactView::Music, true) => CompactView::Clock,
        };
        self.view_t.x = 0.0;
        self.view_t.v = 0.0;
        self.view_t.to(1.0, 680.0, 0.95);
    }

    /// 是否处于需要连续刷新（封面律动条 / 歌词滚动 / 进度条 / 封面悬停）的音乐界面
    pub fn music_animating(&self, now: f64, playing: bool) -> bool {
        let transition = (now - self.lyr_t).abs() < 0.36;
        let music_box_hidden = self.box_open.x < 0.05;
        let compact_music = !self.expanded_target
            && self.compact_view == CompactView::Music
            && music_box_hidden
            && !self.drag_hover
            && !self.stash_box_show;
        let home_music = self.expanded_target && self.page == Page::Home;
        if compact_music {
            return playing || transition || self.lyr_marquee;
        }
        if home_music {
            return playing || transition || self.media_hover.active();
        }
        false
    }

    fn compact_music_width(&self, media: &MediaSnapshot, lyrics: Option<&Lyrics>) -> f32 {
        if self.compact_view != CompactView::Music {
            return COMPACT_W;
        }
        let has_media = media.has_session && !media.title.is_empty();
        if !has_media {
            return COMPACT_W;
        }
        let widest = lyrics
            .map(|l| estimate_text_width(l.widest(), 13.0))
            .unwrap_or(0.0);
        let lyr_w = (widest + 160.0).clamp(190.0, 760.0);
        let w = lyr_w.max(300.0) + 34.0;
        w.clamp(COMPACT_W, 600.0)
    }

    fn update_lyric_state(&mut self, now: f64, media: &MediaSnapshot, lyrics: Option<&Lyrics>) {
        let song_key = if media.has_session && !media.title.is_empty() {
            media.track_key()
        } else {
            String::new()
        };
        if song_key != self.lyr_song_key {
            self.lyr_song_key = song_key;
            self.lyr_idx = -2;
            self.lyr_prev.clear();
            self.lyr_cur.clear();
            self.lyr_is_lyric = false;
            self.lyr_prev_center = false;
            self.lyr_t = now;
        }
        let mut idx = -1i32;
        let mut line = String::new();
        if media.has_session && !media.title.is_empty() {
            if let Some(l) = lyrics {
                let pos = media.position_at(now);
                let (i, text, _tr) = l.at(pos);
                idx = i;
                line = text.to_string();
            }
        }
        let is_lyric = !line.is_empty();
        let text = if is_lyric {
            line
        } else if !media.title.is_empty() {
            if media.artist.is_empty() {
                media.title.clone()
            } else {
                format!("{} · {}", media.title, media.artist)
            }
        } else {
            String::new()
        };
        if idx != self.lyr_idx {
            self.lyr_prev = if self.lyr_idx != -2 {
                self.lyr_cur.clone()
            } else {
                String::new()
            };
            self.lyr_prev_center = if self.lyr_idx != -2 {
                self.lyr_is_lyric
            } else {
                false
            };
            self.lyr_idx = idx;
            self.lyr_t = now;
        }
        self.lyr_is_lyric = is_lyric;
        let full = estimate_text_width(&text, 13.0);
        let tw = (self.compact_w - 122.0).max(20.0);
        self.lyr_marquee = full > tw;
        self.lyr_cur = text;
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<Action> {
        // 后加入的元素优先（例如删除按钮在行之上）
        for (r, a) in self.hits.iter().rev() {
            if r.contains(x, y) {
                return Some(*a);
            }
        }
        None
    }

    pub fn build_scene(
        &mut self,
        now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
        lum: f32,
        scale: f32,
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
    ) -> Scene {
        // 更新 hover 状态（基于上一帧命中区）
        self.hover_action = self
            .cursor
            .and_then(|(x, y)| self.hit_test(x, y));
        self.hits.clear();
        self.compact_w = self.compact_music_width(media, lyrics);
        self.update_lyric_state(now, media, lyrics);

        let mut shapes: Vec<ShapeInstance> = Vec::with_capacity(96);
        let mut images: Vec<ImageInstance> = Vec::with_capacity(8);
        let mut texts: Vec<TextSpec> = Vec::with_capacity(56);

        // ── 几何 ──
        let squash = if self.sw.x < 280.0 { self.poke.x } else { 0.0 };
        let ew = self.sw.x * (1.0 + 0.05 * squash);
        let eh = self.sh.x * (1.0 - 0.14 * squash);
        let cx = WIN_W * 0.5;
        let bottom = WIN_H;
        let body = Rect::new(cx - ew * 0.5, bottom - eh, ew, eh);
        let e = ((eh - COMPACT_H) / (PANEL_H - COMPACT_H)).clamp(0.0, 1.0);
        let rad_t = lerp(18.0, 24.0, e);
        let rad_b = lerp(18.0, 0.0, e);
        let glass = GlassParams {
            win_w: WIN_W,
            cx,
            cy: body.cy(),
            half_w: ew * 0.5,
            half_h: eh * 0.5,
            radii: [rad_t, rad_t, rad_b, rad_b],
            glass_k: self.glass_k.x.clamp(0.0, 1.0),
            lum,
            refraction: self.refraction,
        };

        // ── 收起态内容 ──
        let compact_alpha = self.compact_a.x.clamp(0.0, 1.0);
        let mut compact_hits: Vec<(Rect, Action)> = Vec::new();
        if compact_alpha > 0.01 && (!self.expanded_target || self.compact_a.x > 0.02) {
            let box_vis = self.box_open.x > 0.04;
            let stash_box_mode =
                !self.drag_hover && (self.stash_box_show || self.stash_box_active) && box_vis;
            let drag_box_mode =
                self.drag_hover || (box_vis && !self.stash_box_show && !self.stash_box_active);
            let mode = if drag_box_mode {
                // 开箱动画本身用 op 做淡入，去掉 0.25 阈值避免开箱中途内容跳变
                CompactMode::DragOpen
            } else if stash_box_mode {
                CompactMode::StashTease
            } else if downloads.iter().any(|d| d.active) {
                CompactMode::Download
            } else if self.compact_view == CompactView::Music {
                CompactMode::Music
            } else {
                CompactMode::Clock
            };
            self.paint_compact(
                &mut shapes,
                &mut images,
                &mut texts,
                &mut compact_hits,
                &body,
                mode,
                compact_alpha,
                now,
                downloads,
                stash,
                scale,
                media,
                lyrics,
                cover,
            );
        }

        // ── 展开态内容 ──
        let height_progress = ((eh - COMPACT_H) / (PANEL_H - COMPACT_H)).clamp(0.0, 1.0);
        let reveal = smoothstep(0.93, 0.995, height_progress) * self.content_a.x.clamp(0.0, 1.0);
        if !self.expanded_target {
            self.hits = compact_hits;
        }
        if reveal > 0.01 {
            let panel = Rect::new(PANEL_X, PANEL_Y, PANEL_W, PANEL_H);
            let mut hits = std::mem::take(&mut self.hits);
            {
                let mut p = Painter {
                    shapes: &mut shapes,
                    images: &mut images,
                    texts: &mut texts,
                    hits: &mut hits,
                    scale,
                    alpha: reveal,
                    oy: (1.0 - reveal) * 4.0,
                    hover: self.hover_action,
                };
                self.paint_expanded(&mut p, panel, now, downloads, stash, scale, media, lyrics, cover);
            }
            self.hits = hits;
        }

        Scene {
            glass,
            shapes,
            images,
            cover: cover.cloned(),
            texts,
        }
    }

    // ─────────────── 收起态绘制 ───────────────

    fn paint_compact(
        &self,
        shapes: &mut Vec<ShapeInstance>,
        images: &mut Vec<ImageInstance>,
        texts: &mut Vec<TextSpec>,
        hits: &mut Vec<(Rect, Action)>,
        body: &Rect,
        mode: CompactMode,
        alpha: f32,
        now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
        scale: f32,
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
    ) {
        // 滚轮切换视图时的淡入 + 轻微上移
        let vt = self.view_t.x.clamp(0.0, 1.0);
        let view_alpha = smoothstep(0.0, 1.0, vt);
        let view_dy = if self.compact_view == CompactView::Music || mode == CompactMode::Clock {
            (1.0 - vt) * 5.0
        } else {
            0.0
        };
        let mut p = Painter {
            shapes,
            images,
            texts,
            hits,
            scale,
            alpha: alpha * (0.25 + 0.75 * view_alpha),
            oy: view_dy,
            hover: self.hover_action,
        };
        let cx = WIN_W * 0.5;
        let cy = body.cy();
        let left = cx - 78.0;
        let right = cx + 78.0;

        match mode {
            CompactMode::Clock => {
                let (hh, mm, _, _, wd) = local_time_parts();
                let tstr = format!("{:02}:{:02}", hh, mm);
                p.text(tstr, left, body.y + 7.5, 15.5, 22.0, true, TEXT, 74.0, 0);
                let (_, _, mo, day, _) = local_time_parts();
                let wd_name = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"]
                    .get(wd as usize)
                    .unwrap_or(&"周六");
                p.text(
                    format!("{}/{} {}", mo, day, wd_name),
                    right,
                    body.y + 10.5,
                    11.5,
                    16.0,
                    false,
                    TEXT2,
                    92.0,
                    2,
                );
                if self.stash_count > 0 {
                    // 收起的胶囊右侧小状态点，表示暂存架有内容
                    p.rect(
                        Rect::new(cx + 84.0, cy - 2.5, 5.0, 5.0),
                        ACCENT_SOFT,
                        2.5,
                    );
                }
            }
            CompactMode::Download => {
                let first = downloads.iter().find(|d| d.active);
                if let Some(d) = first {
                    let frac = if d.total > 0 {
                        (d.received as f64 / d.total as f64).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    let name = truncate_chars(&d.name, 16);
                    // 左侧小圆点 + 文件名
                    p.rect(Rect::new(body.x + 14.0, cy - 3.0, 6.0, 6.0), ACCENT, 3.0);
                    p.text(name, body.x + 26.0, body.y + 9.0, 11.5, 16.0, false, TEXT, 98.0, 0);
                    let pct = if d.total > 0 {
                        format!("{:.0}%", frac * 100.0)
                    } else {
                        "下载中".to_string()
                    };
                    p.text(pct, right, body.y + 9.0, 11.5, 16.0, true, TEXT, 48.0, 2);
                    // 底部进度条
                    let track_x = body.x + 14.0;
                    let track_w = body.w - 28.0;
                    let track_y = body.y + body.h - 8.0;
                    p.rect(Rect::new(track_x, track_y, track_w, 3.0), [255, 255, 255, 46], 1.5);
                    if d.total > 0 {
                        let fw = (track_w * frac).max(3.0);
                        p.rect(
                            Rect::new(track_x, track_y, fw, 3.0),
                            [200, 235, 255, 235],
                            1.5,
                        );
                    } else {
                        let tt = (now * 0.55).fract() as f32;
                        let fw = track_w * 0.34;
                        let fx = track_x + (track_w - fw) * (0.5 - 0.5 * (tt * std::f32::consts::TAU).cos());
                        p.rect(
                            Rect::new(fx, track_y, fw, 3.0),
                            [200, 235, 255, 220],
                            1.5,
                        );
                    }
                }
            }
            CompactMode::Music => {
                self.paint_compact_music(&mut p, body, now, media, lyrics, cover);
            }
            CompactMode::DragOpen => {
                let op = self.box_open.x.clamp(0.0, 1.0);
                let ia = smoothstep(0.12, 0.55, op);
                let ta = smoothstep(0.55, 0.95, op);
                // 箱体（随开箱进度上移）
                let bx = cx - 26.0;
                let by = cy - 6.0 - 12.0 * op;
                p.rect(
                    Rect::new(bx, by, 52.0, 34.0),
                    [255, 255, 255, (46.0 * ia) as u8],
                    8.0,
                );
                p.rect_border(
                    Rect::new(bx, by, 52.0, 34.0),
                    [255, 255, 255, 10],
                    8.0,
                    [255, 255, 255, (130.0 * ia) as u8],
                    1.2,
                );
                // 打开的箱盖
                p.rect(
                    Rect::new(cx - 31.0, by - 9.0 - 6.0 * op, 62.0, 7.0),
                    [255, 255, 255, (150.0 * ia) as u8],
                    3.5,
                );
                // 箱内暗槽
                p.rect(
                    Rect::new(bx + 7.0, by + 5.0, 38.0, 6.0),
                    [8, 14, 24, (110.0 * ia) as u8],
                    3.0,
                );
                if ta > 0.01 {
                    let ty = body.y + body.h - 64.0;
                    p.text(
                        format!("松开即可暂存{}", if self.drag_count > 1 { format!(" {} 项", self.drag_count) } else { String::new() }),
                        cx,
                        ty,
                        13.0,
                        18.0,
                        true,
                        [246, 250, 255, (255.0 * ta) as u8],
                        220.0,
                        1,
                    );
                    p.text(
                        "拖入后可在暂存 Tab 拖出",
                        cx,
                        ty + 21.0,
                        10.5,
                        15.0,
                        false,
                        [246, 250, 255, (175.0 * ta) as u8],
                        220.0,
                        1,
                    );
                }
            }
            CompactMode::StashTease => {
                // 小箱子形态：标题 + 最近暂存条目，条目可直接按住拖出或点击
                let op = self.box_open.x.clamp(0.0, 1.0);
                let ia = smoothstep(0.2, 0.8, op);
                let ta = smoothstep(0.55, 0.95, op);
                let a255 = (255.0 * ia) as u8;
                let a140 = (140.0 * ia) as u8;
                let a56 = (56.0 * ia) as u8;
                let a34 = (34.0 * ia) as u8;
                let a70 = (70.0 * ia) as u8;
                let bx = body.x + 12.0;
                let by = body.y + 8.0;
                // 小箱子图标
                p.rect(Rect::new(bx, by + 3.0, 18.0, 13.0), [255, 255, 255, a56], 4.0);
                p.rect_border(
                    Rect::new(bx, by + 3.0, 18.0, 13.0),
                    [255, 255, 255, 8],
                    4.0,
                    [255, 255, 255, a140],
                    1.0,
                );
                p.rect(Rect::new(bx - 2.0, by, 22.0, 4.0), [255, 255, 255, (165.0 * ia) as u8], 2.0);
                p.rect(Rect::new(bx + 7.0, by + 5.0, 4.0, 6.0), [10, 22, 38, (160.0 * ia) as u8], 2.0);
                if ta > 0.01 {
                    p.text(
                        format!("暂存箱 · {} 项", self.stash_count.max(stash.len())),
                        bx + 25.0,
                        body.y + 8.0,
                        12.0,
                        17.0,
                        true,
                        [246, 250, 255, (255.0 * ta) as u8],
                        120.0,
                        0,
                    );
                    p.text(
                        "按住拖出 · 点击打开",
                        body.x + body.w - 12.0,
                        body.y + 10.0,
                        9.5,
                        13.0,
                        false,
                        [246, 250, 255, (140.0 * ta) as u8],
                        110.0,
                        2,
                    );
                }
                if ia > 0.15 {
                    for (i, it) in stash.iter().take(2).enumerate() {
                        let r = Rect::new(
                            body.x + 8.0,
                            body.y + 32.0 + i as f32 * 36.0,
                            body.w - 16.0,
                            32.0,
                        );
                        let act = Action::ActivateStash(it.id);
                        let hovered = p.hover == Some(act);
                        let row_a = if hovered { a70 } else { a34 };
                        p.rect(r, [255, 255, 255, row_a], 10.0);
                        let is_file = it.kind == "file";
                        let icon_col = if is_file {
                            [128, 214, 255, (64.0 * ia) as u8]
                        } else {
                            [185, 160, 255, (64.0 * ia) as u8]
                        };
                        p.rect(Rect::new(r.x + 8.0, r.y + 7.0, 18.0, 18.0), icon_col, 6.0);
                        p.text(
                            if is_file {
                                if it.is_dir { "夹" } else { "文" }
                            } else {
                                "字"
                            },
                            r.x + 17.0,
                            r.y + 9.5,
                            9.5,
                            14.0,
                            true,
                            [246, 250, 255, a255],
                            24.0,
                            1,
                        );
                        let name = if is_file {
                            it.name.clone()
                        } else {
                            truncate_chars(&it.text.replace('\n', " "), 16)
                        };
                        p.text(
                            &name,
                            r.x + 32.0,
                            r.y + 7.5,
                            11.5,
                            16.0,
                            true,
                            [246, 250, 255, a255],
                            r.w - 78.0,
                            0,
                        );
                        let tag = if is_file {
                            if it.is_dir { "文件夹" } else { "文件" }
                        } else {
                            "文本"
                        };
                        p.text(
                            tag,
                            r.x + r.w - 8.0,
                            r.y + 9.5,
                            9.5,
                            13.0,
                            false,
                            [246, 250, 255, a140],
                            40.0,
                            2,
                        );
                        if ia > 0.5 {
                            p.hit(r, act);
                        }
                    }
                    if stash.is_empty() {
                        p.text(
                            format!("已暂存 {} 项", self.stash_count.max(1)),
                            body.cx(),
                            body.y + 56.0,
                            12.0,
                            17.0,
                            true,
                            [246, 250, 255, a255],
                            160.0,
                            1,
                        );
                    }
                }
            }
        }
    }

    // ─────────────── 收起态音乐视图 ───────────────

    fn paint_compact_music(
        &self,
        p: &mut Painter,
        body: &Rect,
        now: f64,
        media: &MediaSnapshot,
        _lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
    ) {
        let has_media = media.has_session && !media.title.is_empty();
        let cy = body.cy();
        // 左侧专辑封面
        let cr = Rect::new(body.x + 8.0, cy - 13.0, 26.0, 26.0);
        let mut drew_cover = false;
        if has_media && cover.is_some() {
            p.cover(cr, 7.0, 1.0);
            drew_cover = true;
        }
        if !drew_cover {
            p.rect(cr, [255, 255, 255, 30], 7.0);
            draw_note(p, cr.cx(), cr.cy(), 14.0, [246, 250, 255, 205]);
        }

        // 右侧播放 / 暂停键
        let pr = Rect::new(body.x + body.w - 36.0, cy - 14.0, 28.0, 28.0);
        if p.hover == Some(Action::MediaPlayPause) {
            p.rect(Rect::new(pr.x, pr.y, pr.w, pr.h), [255, 255, 255, 56], 14.0);
        }
        if media.playing {
            draw_pause(p, pr.cx(), cy, 4.2, 13.0, [246, 250, 255, 245]);
        } else {
            draw_triangle(p, pr.cx() - 4.5, cy, 10.0, 13.0, 1, [246, 250, 255, 245]);
        }
        p.hit(pr, Action::MediaPlayPause);

        // 音频律动条（4 根）
        let bars_w = 26.0f32;
        let bx = pr.x - 6.0 - bars_w;
        for i in 0..4 {
            let idx = i as f32;
            let amp = if media.playing { 1.0 } else { 0.22 };
            let ph = (now as f32) * (7.3 + idx * 2.1) + idx * 1.7;
            let target = 0.18 + amp * (0.55 + 0.45 * ph.sin().powi(2));
            let h = 4.0 + 14.0 * target;
            let br = Rect::new(bx + idx * 7.0, cy - h * 0.5, 3.6, h);
            p.rect(br, [246, 250, 255, 216], 1.8);
        }

        // 中间文本：当前歌词（居中）或 标题 · 歌手（靠左），过长时跑马灯滚动
        let tx = cr.x + cr.w + 10.0;
        let tw = (bx - 10.0 - tx).max(0.0);
        if tw < 8.0 {
            return;
        }
        let text = if self.lyr_cur.is_empty() {
            "未在播放"
        } else {
            self.lyr_cur.as_str()
        };
        let clip = [tx, body.y, tw, body.h];
        let k = ease_out_cubic(((now - self.lyr_t) / 0.32) as f32);
        let animating = k < 1.0 && !self.lyr_prev.is_empty();
        if animating {
            // 旧行上移 9px 并淡出
            let a = ((1.0 - k) * 255.0).clamp(0.0, 255.0) as u8;
            let (ox, oa) = if self.lyr_prev_center {
                (tx + tw * 0.5, 1)
            } else {
                (tx, 0)
            };
            p.text_clipped(
                &self.lyr_prev,
                ox,
                body.y + 8.0 - 9.0 * k,
                13.0,
                20.0,
                false,
                [246, 250, 255, a],
                tw,
                oa,
                clip,
            );
        }
        let y_new = body.y + 8.0 + if animating { 9.0 * (1.0 - k) } else { 0.0 };
        let alpha_new = if animating {
            (k * 255.0).clamp(0.0, 255.0) as u8
        } else {
            255
        };
        let full = estimate_text_width(text, 13.0);
        if full <= tw {
            let (x, align) = if self.lyr_is_lyric && text != "未在播放" {
                (tx + tw * 0.5, 1)
            } else {
                (tx, 0)
            };
            p.text_clipped(
                text,
                x,
                y_new,
                13.0,
                20.0,
                false,
                [246, 250, 255, alpha_new],
                tw,
                align,
                clip,
            );
        } else {
            // 跑马灯：先停留 2 秒，再以 34px/s 滚动，间隔 40px 循环
            let gap = 40.0f32;
            let speed = 34.0f32;
            let period = (full + gap) / speed;
            let t = (now - self.lyr_t).max(0.0) as f32;
            let ph = t % (period + 2.0);
            let off = if ph < 2.0 { 0.0 } else { (ph - 2.0) * speed };
            for kk in 0..2 {
                let x = tx - off + kk as f32 * (full + gap);
                p.text_clipped(
                    text,
                    x,
                    y_new,
                    13.0,
                    20.0,
                    false,
                    [246, 250, 255, alpha_new],
                    full + 4.0,
                    0,
                    clip,
                );
            }
        }
    }

    // ─────────────── 展开态绘制 ───────────────

    fn paint_expanded(
        &self,
        p: &mut Painter,
        panel: Rect,
        now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
        scale: f32,
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
    ) {
        let oy = p.oy;
        // 顶部导航栏
        let nav_y = NAV_Y + oy;
        // 品牌标识点
        p.rect(Rect::new(156.0, nav_y + 11.0, 10.0, 10.0), ACCENT, 5.0);
        p.text("Wisland", 173.0, nav_y + 7.5, 13.5, 19.0, true, TEXT, 110.0, 0);

        let tab_w = NAV_TAB_W;
        let tab_h = NAV_TAB_H;
        let gap = NAV_GAP;
        // 悬停柔光底层（随 hover 弹簧放大、淡入）
        for i in 0..NAV_TABS.len() {
            let hov = self.nav_hover_amt[i].x.clamp(0.0, 1.3);
            if hov > 0.01 {
                let grow = 1.6 * hov;
                let r = nav_tab_rect(i).inflate(grow);
                p.rect(
                    Rect::new(r.x, r.y + oy, r.w, r.h),
                    [255, 255, 255, (36.0 * hov) as u8],
                    16.0 + grow,
                );
            }
        }
        // 选中胶囊：在 Tab 之间丝滑滑动并带 Q 弹回弹
        let pill_x = nav_tab_rect(0).x + self.nav_pill.x * (tab_w + gap);
        let pill_r = Rect::new(pill_x, nav_y, tab_w, tab_h);
        p.rect(pill_r, PILL_LIGHT, 16.0);
        // 胶囊移动时的柔和高光，让滑动更有液态质感
        let pill_vel = self.nav_pill.v.clamp(-12.0, 12.0);
        if pill_vel.abs() > 0.15 {
            let stretch = (pill_vel.abs() * 0.9).min(10.0);
            let hx = if pill_vel > 0.0 {
                pill_x + tab_w - 10.0 - stretch * 0.5
            } else {
                pill_x + 10.0 - stretch * 0.5
            };
            p.rect(
                Rect::new(hx, nav_y + 3.0, stretch, tab_h - 6.0),
                [255, 255, 255, 40],
                16.0,
            );
        }

        for (i, (pg, label)) in NAV_TABS.iter().enumerate() {
            let r = Rect::new(nav_tab_rect(i).x, nav_y, tab_w, tab_h);
            let active = self.page == *pg;
            let act = Action::Nav(*pg);
            // 标签与选中胶囊位置联动：胶囊滑过时颜色从浅白平滑过渡到深色
            let near = (1.0 - (self.nav_pill.x - i as f32).abs()).clamp(0.0, 1.0);
            let act_k = smoothstep(0.05, 0.72, near);
            let col = mix_color(TEXT2, DARK, act_k);
            // 悬停弹跳：先向上弹起，再落地轻微回弹
            let bounce = self.nav_bounce[i].x.clamp(-0.42, 1.15);
            let lift = 5.0 * bounce;
            let grow = 2.1 * bounce.max(0.0);
            let fs = 12.5 + grow;
            let lh = 18.0 + grow * 1.3;
            let ty = r.y + 7.0 - lift * 0.5 - grow * 0.5;
            p.text(*label, r.cx(), ty, fs, lh, active || act_k > 0.45, col, 60.0, 1);
            p.hit(r, act);
            // 状态小圆点（跟随弹跳轻微联动）
            let dot = match pg {
                Page::Downloads if downloads.iter().any(|d| d.active) => Some(ACCENT),
                Page::Stash if !stash.is_empty() => Some([255, 255, 255, 210]),
                _ => None,
            };
            if let Some(col) = dot {
                p.rect(
                    Rect::new(
                        r.x + r.w - 15.0,
                        r.y + 6.0 - lift * 0.35,
                        5.0,
                        5.0,
                    ),
                    col,
                    2.5,
                );
            }
        }
        // 顶栏底部分隔线
        p.rect(
            Rect::new(PANEL_X + 24.0, nav_y + 42.0, PANEL_W - 48.0, 1.0),
            [255, 255, 255, 28],
            0.5,
        );

        // 页面内容 Q 弹切换：欠阻尼弹簧淡入 + 上浮回弹（过冲时轻微上探）
        let raw_pt = self.page_t.x;
        let pt = raw_pt.clamp(0.0, 1.0);
        let page_alpha = (0.16 + 0.84 * smoothstep(0.0, 0.88, pt)) * p.alpha;
        let page_dy = (1.0 - raw_pt) * 13.0;
        let mut pp = Painter {
            shapes: &mut *p.shapes,
            images: &mut *p.images,
            texts: &mut *p.texts,
            hits: &mut *p.hits,
            scale,
            alpha: page_alpha,
            oy: p.oy + page_dy,
            hover: p.hover,
        };

        match self.page {
            Page::Home => self.paint_home(&mut pp, now, downloads, stash, media, lyrics, cover),
            Page::Downloads => self.paint_downloads(&mut pp, downloads, now),
            Page::Stash => self.paint_stash(&mut pp, stash),
            Page::Settings => self.paint_settings(&mut pp),
        }
        let _ = panel;
    }

    fn paint_home(
        &self,
        p: &mut Painter,
        now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
        media: &MediaSnapshot,
        lyrics: Option<&Lyrics>,
        cover: Option<&CoverData>,
    ) {
        // ── 左侧：媒体播放卡片（封面悬停放大上浮 + 主色柔光 + 进度条 + 控制键） ──
        let card = media_card_rect();
        let hov = self.media_hover.x.clamp(0.0, 1.0);
        p.card(card, 20.0, false);
        if hov > 0.01 {
            p.rect_border(
                card,
                [255, 255, 255, (16.0 + 10.0 * hov) as u8],
                20.0,
                [255, 255, 255, (42.0 + 34.0 * hov) as u8],
                1.0,
            );
        }
        let has_media = media.has_session && !media.title.is_empty();
        let ccx = card.cx();
        let base_cs = 58.0f32;
        let cs = base_cs * (1.0 + 0.07 * hov);
        let ccy = card.y + 42.0 - 2.5 * hov;
        let cr = Rect::new(ccx - cs * 0.5, ccy - cs * 0.5, cs, cs);

        // 封面主色柔光（多层叠加模拟径向光晕）
        if hov > 0.01 && has_media {
            if let Some(c) = cover {
                // 由外向内叠加低透明度圆角层，近似径向主色柔光
                for i in 0..10 {
                    let grow = 17.0 - i as f32 * 1.75;
                    let gr = Rect::new(
                        cr.x - grow,
                        cr.y - grow * 0.7 + 2.0,
                        cr.w + grow * 2.0,
                        cr.h + grow * 1.9 + 2.0,
                    );
                    let ga = (18.0 * hov).clamp(1.0, 48.0) as u8;
                    p.rect(
                        gr,
                        [c.glow[0], c.glow[1], c.glow[2], ga],
                        20.0 + grow * 0.72,
                    );
                }
            }
        }

        let mut drew_cover = false;
        if has_media && cover.is_some() {
            p.cover(cr, 14.0 * (1.0 + 0.04 * hov), 1.0);
            drew_cover = true;
        }
        if !drew_cover {
            p.rect(cr, [255, 255, 255, 34], 14.0);
            draw_note(p, cr.cx(), cr.cy(), cr.w * 0.45, [246, 250, 255, 170]);
        }

        // 标题 · 歌手 / 来源
        let title = if has_media {
            if media.artist.is_empty() {
                media.title.clone()
            } else {
                format!("{} · {}", media.title, media.artist)
            }
        } else {
            "未在播放".to_string()
        };
        p.text(
            title,
            ccx,
            card.y + 72.0,
            13.0,
            18.0,
            true,
            TEXT,
            198.0,
            1,
        );
        let sub = if has_media {
            let app = if media.app_name.is_empty() {
                "系统媒体"
            } else {
                media.app_name.as_str()
            };
            let has_lyrics = lyrics.map(|l| !l.lines.is_empty()).unwrap_or(false);
            if has_lyrics {
                format!("歌词同步中 · {}", app)
            } else {
                app.to_string()
            }
        } else {
            "在网易云 / QQ音乐 播放后同步歌词".to_string()
        };
        p.text(
            sub,
            ccx,
            card.y + 90.0,
            10.0,
            13.0,
            false,
            TEXT3,
            198.0,
            1,
        );

        // 进度条：悬停加粗，点击/释放跳转进度
        let track_x = card.x + 14.0;
        let track_w = card.w - 28.0;
        let bar_h = 4.0 + 3.0 * hov;
        let bar_y = card.y + 108.0;
        let dur = media.duration.max(0.0);
        let pos = if has_media && dur > 0.05 {
            media.position_at(now).clamp(0.0, dur)
        } else {
            0.0
        };
        let frac = if dur > 0.05 {
            (pos / dur).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bar_hover = p.hover == Some(Action::SeekZone);
        let draw_bh = bar_h + if bar_hover { 1.0 } else { 0.0 };
        let bar_rect = Rect::new(track_x, bar_y - (draw_bh - 4.0) * 0.5, track_w, draw_bh);
        p.rect(bar_rect, [255, 255, 255, 46], draw_bh * 0.5);
        if frac > 0.0 {
            let fw = (track_w as f64 * frac) as f32;
            let fw = fw.max(draw_bh);
            p.rect(
                Rect::new(bar_rect.x, bar_rect.y, fw, draw_bh),
                [244, 249, 255, 240],
                draw_bh * 0.5,
            );
        }
        let seek_hit = Rect::new(track_x - 4.0, bar_y - 10.0, track_w + 8.0, 24.0);
        p.hit(seek_hit, Action::SeekZone);
        p.text(
            format_time(pos as f32),
            track_x,
            bar_y + 10.0,
            9.5,
            12.0,
            false,
            TEXT3,
            60.0,
            0,
        );
        p.text(
            format_time(dur as f32),
            track_x + track_w,
            bar_y + 10.0,
            9.5,
            12.0,
            false,
            TEXT3,
            60.0,
            2,
        );

        // 播放控制：上一首 / 播放暂停 / 下一首
        let ctrl_cy = card.y + 149.0;
        let prev_r = Rect::new(ccx - 58.0 - 17.0, ctrl_cy - 17.0, 34.0, 34.0);
        let play_r = Rect::new(ccx - 19.0, ctrl_cy - 19.0, 38.0, 38.0);
        let next_r = Rect::new(ccx + 58.0 - 17.0, ctrl_cy - 17.0, 34.0, 34.0);

        let prev_hov = p.hover == Some(Action::MediaPrev);
        if prev_hov {
            p.rect(prev_r, [255, 255, 255, 60], 17.0);
        } else {
            p.rect(prev_r, [255, 255, 255, 26], 17.0);
        }
        p.rect(
            Rect::new(prev_r.cx() - 8.6, ctrl_cy - 6.0, 2.2, 12.0),
            [246, 250, 255, 240],
            1.1,
        );
        draw_triangle(
            p,
            prev_r.cx() - 5.6,
            ctrl_cy,
            9.6,
            12.4,
            -1,
            [246, 250, 255, 240],
        );
        p.hit(prev_r, Action::MediaPrev);

        let play_hov = p.hover == Some(Action::MediaPlayPause);
        if has_media {
            p.rect(
                play_r,
                if play_hov {
                    [255, 255, 255, 255]
                } else {
                    [242, 248, 255, 238]
                },
                19.0,
            );
            if media.playing {
                draw_pause(p, play_r.cx(), ctrl_cy, 4.4, 14.0, [16, 18, 26, 245]);
            } else {
                draw_triangle(
                    p,
                    play_r.cx() - 4.6,
                    ctrl_cy,
                    10.4,
                    14.0,
                    1,
                    [16, 18, 26, 245],
                );
            }
        } else {
            p.rect(play_r, [255, 255, 255, 32], 19.0);
            draw_triangle(
                p,
                play_r.cx() - 4.6,
                ctrl_cy,
                10.4,
                14.0,
                1,
                [246, 250, 255, 120],
            );
        }
        p.hit(play_r, Action::MediaPlayPause);

        let next_hov = p.hover == Some(Action::MediaNext);
        if next_hov {
            p.rect(next_r, [255, 255, 255, 60], 17.0);
        } else {
            p.rect(next_r, [255, 255, 255, 26], 17.0);
        }
        draw_triangle(
            p,
            next_r.cx() - 4.0,
            ctrl_cy,
            9.6,
            12.4,
            1,
            [246, 250, 255, 240],
        );
        p.rect(
            Rect::new(next_r.cx() + 6.4, ctrl_cy - 6.0, 2.2, 12.0),
            [246, 250, 255, 240],
            1.1,
        );
        p.hit(next_r, Action::MediaNext);

        // ── 右侧：时钟 / 日期 + 状态卡 + 快捷按钮 ──
        let (hh, mm, mo, day, wd) = local_time_parts();
        p.text(
            format!("{:02}:{:02}", hh, mm),
            400.0,
            478.0,
            34.0,
            44.0,
            true,
            TEXT,
            130.0,
            0,
        );
        let wd_name = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"]
            .get(wd as usize)
            .unwrap_or(&"周六");
        p.text(
            format!("{}月{}日 {}", mo, day, wd_name),
            402.0,
            523.0,
            12.5,
            18.0,
            false,
            TEXT2,
            160.0,
            0,
        );
        p.text(
            "Rust 原生 · wgpu 液态玻璃",
            402.0,
            543.0,
            10.5,
            15.0,
            false,
            TEXT3,
            180.0,
            0,
        );

        let active_n = downloads.iter().filter(|d| d.active).count();
        let cards = [
            (
                Rect::new(538.0, 484.0, 188.0, 58.0),
                "下载任务",
                if active_n > 0 {
                    format!("{} 个进行中", active_n)
                } else {
                    "当前空闲".to_string()
                },
                Action::Nav(Page::Downloads),
                active_n > 0,
            ),
            (
                Rect::new(538.0, 552.0, 188.0, 58.0),
                "暂存架",
                if stash.is_empty() {
                    "还没有内容".to_string()
                } else {
                    format!("{} 项内容", stash.len())
                },
                Action::Nav(Page::Stash),
                !stash.is_empty(),
            ),
        ];
        for (r, title, value, act, hot) in cards {
            p.card(r, 15.0, p.hover == Some(act));
            p.text(title, r.x + 16.0, r.y + 9.0, 11.5, 16.0, false, TEXT3, 110.0, 0);
            p.text(
                value,
                r.x + 16.0,
                r.y + 28.0,
                15.5,
                21.0,
                true,
                if hot { TEXT } else { TEXT2 },
                158.0,
                0,
            );
            p.rect(
                Rect::new(r.x + r.w - 26.0, r.cy() - 3.0, 6.0, 6.0),
                if hot { ACCENT } else { [255, 255, 255, 70] },
                3.0,
            );
            p.hit(r, act);
        }

        let by = 614.0;
        let pin_label = if self.pinned { "常驻展开中" } else { "常驻展开" };
        let b1 = Rect::new(400.0, by, 102.0, 30.0);
        p.button(b1, pin_label, Action::TogglePin, self.pinned);
        let b2 = Rect::new(508.0, by, 82.0, 30.0);
        p.button(b2, "立即收起", Action::Collapse, false);
        let b3 = Rect::new(596.0, by, 100.0, 30.0);
        p.button(b3, "退出 Wisland", Action::Quit, false);
    }

    fn paint_downloads(&self, p: &mut Painter, downloads: &[DownloadItem], now: f64) {
        let oy = p.oy;
        p.text("下载任务", 166.0, 478.0 + oy, 16.0, 22.0, true, TEXT, 160.0, 0);
        let active_n = downloads.iter().filter(|d| d.active).count();
        let summary = if downloads.is_empty() {
            "暂无任务".to_string()
        } else if active_n > 0 {
            format!("{} 个进行中 · 共 {} 个", active_n, downloads.len())
        } else {
            format!("共 {} 个", downloads.len())
        };
        p.text(
            summary,
            PANEL_X + PANEL_W - 24.0,
            481.5 + oy,
            11.5,
            16.0,
            false,
            TEXT2,
            200.0,
            2,
        );

        if downloads.is_empty() {
            let r = Rect::new(166.0, 518.0 + oy, 568.0, 112.0);
            p.rect_border(r, [255, 255, 255, 14], 18.0, [255, 255, 255, 38], 1.0);
            // 下载箭头图标（圆底 + 竖线 + 横线）
            let icx = 450.0;
            let icy = 552.0 + oy;
            p.rect(Rect::new(icx - 17.0, icy - 17.0, 34.0, 34.0), [255, 255, 255, 26], 17.0);
            p.rect(Rect::new(icx - 1.5, icy - 9.0, 3.0, 11.0), TEXT2, 1.5);
            p.rect(Rect::new(icx - 2.5, icy + 1.0, 5.0, 5.0), TEXT2, 1.0);
            p.text(
                "当前没有下载任务",
                icx,
                578.0 + oy,
                15.0,
                21.0,
                true,
                TEXT,
                300.0,
                1,
            );
            p.text(
                "在浏览器或网盘开始下载后会显示在这里",
                icx,
                602.0 + oy,
                11.5,
                16.0,
                false,
                TEXT3,
                360.0,
                1,
            );
            return;
        }

        let row_h = 42.0;
        let gap = 5.0;
        let max_rows = 3usize;
        for (i, d) in downloads.iter().take(max_rows).enumerate() {
            let y = 506.0 + oy + i as f32 * (row_h + gap);
            let r = Rect::new(166.0, y, 568.0, row_h);
            p.rect(r, [255, 255, 255, 24], 14.0);
            // 进度计算
            let frac = if d.total > 0 {
                (d.received as f64 / d.total as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            // 文件名
            let dot_col = if d.active { ACCENT } else { GREEN };
            p.rect(Rect::new(r.x + 14.0, y + 10.0, 6.0, 6.0), dot_col, 3.0);
            p.text(
                &d.name,
                r.x + 27.0,
                y + 7.0,
                12.5,
                18.0,
                true,
                TEXT,
                300.0,
                0,
            );
            // 右侧状态
            let info = if d.active {
                if d.total > 0 {
                    let speed = if d.speed > 1.0 {
                        format!("{} · ", format_bytes(d.speed) + "/s")
                    } else {
                        String::new()
                    };
                    format!("{}{:.0}%", speed, frac * 100.0)
                } else {
                    format!("{} · 下载中", format_bytes(d.received as f64))
                }
            } else {
                format!("已完成 · {}", format_bytes(d.received as f64))
            };
            p.text(
                &info,
                r.x + r.w - 14.0,
                y + 7.5,
                11.5,
                17.0,
                false,
                if d.active { TEXT2 } else { GREEN },
                240.0,
                2,
            );
            // 进度条
            let track_x = r.x + 14.0;
            let track_y = y + 28.0;
            let track_w = r.w - 28.0;
            p.rect(Rect::new(track_x, track_y, track_w, 5.0), TRACK, 2.5);
            if d.active && d.total == 0 {
                // 不确定进度：来回滑动亮条
                let fw = track_w * 0.30;
                let t = (now * 0.6).fract() as f32;
                let fx = track_x + (track_w - fw) * (0.5 - 0.5 * (t * std::f32::consts::TAU).cos());
                p.rect(Rect::new(fx, track_y, fw, 5.0), [190, 232, 255, 230], 2.5);
            } else {
                let fill = if d.active { frac } else { 1.0 };
                let fw = (track_w * fill).max(5.0);
                let col = if d.active {
                    [150, 222, 255, 235]
                } else {
                    [128, 242, 190, 225]
                };
                p.rect(Rect::new(track_x, track_y, fw, 5.0), col, 2.5);
            }
        }
        if downloads.len() > max_rows {
            p.text(
                format!("还有 {} 个任务…", downloads.len() - max_rows),
                PANEL_X + PANEL_W - 24.0,
                650.0 + oy,
                10.5,
                14.0,
                false,
                TEXT3,
                180.0,
                2,
            );
        }
    }

    fn paint_stash(&self, p: &mut Painter, stash: &[crate::model::StashItem]) {
        let oy = p.oy;
        p.text("暂存架", 166.0, 478.0 + oy, 16.0, 22.0, true, TEXT, 160.0, 0);
        p.text(
            "拖到胶囊可暂存 · 按住条目拖出，或点击打开 / 复制",
            PANEL_X + PANEL_W - 24.0,
            481.5 + oy,
            11.5,
            16.0,
            false,
            TEXT3,
            330.0,
            2,
        );

        if stash.is_empty() {
            let r = Rect::new(166.0, 518.0 + oy, 568.0, 112.0);
            p.rect_border(r, [255, 255, 255, 14], 18.0, [255, 255, 255, 38], 1.0);
            // 开盖小箱子图标
            let icx = 450.0;
            let icy = 552.0 + oy;
            p.rect(Rect::new(icx - 20.0, icy - 6.0, 40.0, 26.0), [255, 255, 255, 36], 6.0);
            p.rect_border(
                Rect::new(icx - 20.0, icy - 6.0, 40.0, 26.0),
                [255, 255, 255, 8],
                6.0,
                [255, 255, 255, 110],
                1.2,
            );
            p.rect(Rect::new(icx - 24.0, icy - 13.0, 48.0, 6.0), [255, 255, 255, 135], 3.0);
            p.rect(Rect::new(icx - 3.0, icy + 2.0, 6.0, 10.0), [10, 22, 38, 130], 3.0);
            p.text(
                "把文件拖到灵动岛上即可暂存",
                icx,
                588.0 + oy,
                15.0,
                21.0,
                true,
                TEXT,
                320.0,
                1,
            );
            p.text(
                "收起时靠近胶囊，它会像箱子一样纵向打开",
                icx,
                611.0 + oy,
                11.5,
                16.0,
                false,
                TEXT3,
                360.0,
                1,
            );
            return;
        }

        let row_h = 42.0;
        let gap = 5.0;
        let max_rows = 3usize;
        for (i, it) in stash.iter().take(max_rows).enumerate() {
            let y = 506.0 + oy + i as f32 * (row_h + gap);
            let r = Rect::new(166.0, y, 568.0, row_h);
            let act = Action::ActivateStash(it.id);
            let hovered = p.hover == Some(act);
            p.rect(r, if hovered { CARD_HOVER } else { CARD }, 14.0);
            let is_file = it.kind == "file";
            // 图标
            let icon_col = if is_file { ACCENT_SOFT } else { [185, 160, 255, 60] };
            p.rect(Rect::new(r.x + 12.0, y + 9.0, 24.0, 24.0), icon_col, 8.0);
            p.text(
                if is_file {
                    if it.is_dir { "夹" } else { "文" }
                } else {
                    "字"
                },
                r.x + 24.0,
                y + 12.0,
                11.0,
                16.0,
                true,
                TEXT,
                30.0,
                1,
            );
            // 名称与元信息
            let name = if is_file {
                it.name.clone()
            } else {
                truncate_chars(&it.text.replace('\n', " "), 38)
            };
            p.text(
                &name,
                r.x + 46.0,
                y + 7.0,
                12.5,
                18.0,
                true,
                TEXT,
                360.0,
                0,
            );
            let meta = if is_file {
                let kind = if it.is_dir { "文件夹" } else { "文件" };
                match std::fs::metadata(&it.path) {
                    Ok(m) if m.is_file() => format!("{} · {}", kind, format_bytes(m.len() as f64)),
                    _ => kind.to_string(),
                }
            } else {
                "文本".to_string()
            };
            p.text(
                &meta,
                r.x + 46.0,
                y + 24.5,
                10.5,
                14.0,
                false,
                TEXT3,
                240.0,
                0,
            );
            p.hit(r, act);
            // 删除按钮
            let del = Rect::new(r.x + r.w - 34.0, y + 10.0, 22.0, 22.0);
            let dact = Action::RemoveStash(it.id);
            let dhover = p.hover == Some(dact);
            p.rect(
                del,
                if dhover {
                    [255, 255, 255, 52]
                } else {
                    [255, 255, 255, 22]
                },
                11.0,
            );
            p.text("×", del.cx(), y + 11.5, 14.0, 19.0, false, TEXT2, 20.0, 1);
            p.hit(del, dact);
        }
        if stash.len() > max_rows {
            p.text(
                format!("还有 {} 项…", stash.len() - max_rows),
                PANEL_X + PANEL_W - 24.0,
                650.0 + oy,
                10.5,
                14.0,
                false,
                TEXT3,
                180.0,
                2,
            );
        }
    }

    fn paint_settings(&self, p: &mut Painter) {
        let oy = p.oy;
        p.text("设置", 166.0, 478.0 + oy, 16.0, 22.0, true, TEXT, 120.0, 0);
        p.text(
            "Rust 原生版 0.1.0 · wgpu 30",
            PANEL_X + PANEL_W - 24.0,
            482.0 + oy,
            11.0,
            15.0,
            false,
            TEXT3,
            220.0,
            2,
        );

        let rows = [
            (
                "展开方式",
                if self.pinned {
                    "当前：常驻展开"
                } else {
                    "当前：悬停展开，移开 0.3 秒后收起"
                },
                if self.pinned { "切换为悬停" } else { "切换为常驻" },
                Action::TogglePin,
                self.pinned,
            ),
            (
                "液态玻璃折射",
                "边缘环带放大背景 1.46×，呈现光路扭曲",
                if self.refraction { "已开启" } else { "已关闭" },
                Action::ToggleRefraction,
                self.refraction,
            ),
            (
                "数据与暂存",
                "config.json / stash.json 所在目录",
                "打开目录",
                Action::OpenDataDir,
                false,
            ),
        ];
        for (i, (title, desc, btn, act, on)) in rows.iter().enumerate() {
            let r = Rect::new(166.0, 508.0 + oy + i as f32 * 46.0, 568.0, 40.0);
            p.rect(r, CARD, 14.0);
            p.text(*title, r.x + 16.0, r.y + 6.0, 12.5, 17.0, true, TEXT, 200.0, 0);
            p.text(*desc, r.x + 16.0, r.y + 22.0, 10.5, 14.0, false, TEXT3, 360.0, 0);
            let br = Rect::new(r.x + r.w - 114.0, r.y + 8.0, 100.0, 24.0);
            let hovered = p.hover == Some(*act);
            if *on {
                p.rect(br, [190, 235, 255, 225], 12.0);
                p.text(*btn, br.cx(), br.y + 4.5, 11.5, 16.0, true, DARK, 90.0, 1);
            } else {
                p.rect(
                    br,
                    if hovered {
                        [255, 255, 255, 54]
                    } else {
                        [255, 255, 255, 28]
                    },
                    12.0,
                );
                p.rect_border(br, [255, 255, 255, 0], 12.0, [255, 255, 255, 66], 1.0);
                p.text(*btn, br.cx(), br.y + 4.5, 11.5, 16.0, false, TEXT2, 90.0, 1);
            }
            p.hit(br, *act);
        }
    }
}

// ───────────────────────── 绘制辅助 ─────────────────────────

pub struct Painter<'a> {
    pub shapes: &'a mut Vec<ShapeInstance>,
    pub images: &'a mut Vec<ImageInstance>,
    pub texts: &'a mut Vec<TextSpec>,
    pub hits: &'a mut Vec<(Rect, Action)>,
    pub scale: f32,
    pub alpha: f32,
    pub oy: f32,
    pub hover: Option<Action>,
}

impl<'a> Painter<'a> {
    fn rgba(&self, c: [u8; 4], a: f32) -> [f32; 4] {
        let alpha = (c[3] as f32 / 255.0) * self.alpha * a;
        [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, alpha.clamp(0.0, 1.0)]
    }

    pub fn rect(&mut self, r: Rect, color: [u8; 4], radius: f32) {
        self.shapes.push(ShapeInstance {
            rect: [
                r.x * self.scale,
                (r.y + self.oy) * self.scale,
                r.w * self.scale,
                r.h * self.scale,
            ],
            color: self.rgba(color, 1.0),
            params: [radius * self.scale, 0.0, 0.0, 0.0],
            border: [0.0; 4],
        });
    }

    pub fn rect_border(
        &mut self,
        r: Rect,
        color: [u8; 4],
        radius: f32,
        border_color: [u8; 4],
        border_w: f32,
    ) {
        self.shapes.push(ShapeInstance {
            rect: [
                r.x * self.scale,
                (r.y + self.oy) * self.scale,
                r.w * self.scale,
                r.h * self.scale,
            ],
            color: self.rgba(color, 1.0),
            params: [radius * self.scale, border_w * self.scale, 0.0, 0.0],
            border: self.rgba(border_color, 1.0),
        });
    }

    pub fn text(
        &mut self,
        text: impl Into<String>,
        x: f32,
        y: f32,
        size: f32,
        line_h: f32,
        bold: bool,
        color: [u8; 4],
        max_w: f32,
        align: u8,
    ) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        let a = ((color[3] as f32) * self.alpha).round().clamp(0.0, 255.0) as u8;
        if a == 0 {
            return;
        }
        self.texts.push(TextSpec {
            text,
            x,
            y: y + self.oy,
            size,
            line_h,
            bold,
            color: [color[0], color[1], color[2], a],
            max_w,
            align,
            clip: None,
        });
    }

    /// 带裁剪区域的文本（歌词跑马灯与换行动画共用）
    pub fn text_clipped(
        &mut self,
        text: impl Into<String>,
        x: f32,
        y: f32,
        size: f32,
        line_h: f32,
        bold: bool,
        color: [u8; 4],
        max_w: f32,
        align: u8,
        clip: [f32; 4],
    ) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        let a = ((color[3] as f32) * self.alpha).round().clamp(0.0, 255.0) as u8;
        if a == 0 {
            return;
        }
        self.texts.push(TextSpec {
            text,
            x,
            y: y + self.oy,
            size,
            line_h,
            bold,
            color: [color[0], color[1], color[2], a],
            max_w,
            align,
            clip: Some([clip[0], clip[1] + self.oy, clip[2], clip[3]]),
        });
    }

    /// 绘制当前封面纹理（圆角矩形，纹理坐标自动适配）
    pub fn cover(&mut self, r: Rect, radius: f32, alpha: f32) {
        let a = (self.alpha * alpha).clamp(0.0, 1.0);
        if a <= 0.001 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.images.push(ImageInstance {
            rect: [
                r.x * self.scale,
                (r.y + self.oy) * self.scale,
                r.w * self.scale,
                r.h * self.scale,
            ],
            params: [radius * self.scale, a, 0.0, 0.0],
        });
    }

    pub fn hit(&mut self, r: Rect, action: Action) {
        self.hits.push((r, action));
    }

    pub fn card(&mut self, r: Rect, radius: f32, hovered: bool) {
        if hovered {
            self.rect_border(r, CARD_HOVER, radius, [255, 255, 255, 90], 1.0);
        } else {
            self.rect_border(r, CARD, radius, CARD_BORDER, 1.0);
        }
    }

    pub fn button(&mut self, r: Rect, label: &str, action: Action, active: bool) {
        let hovered = self.hover == Some(action);
        if active {
            self.rect(r, [190, 235, 255, 225], r.h * 0.5);
            self.text(label, r.cx(), r.y + 7.0, 12.0, 17.0, true, DARK, r.w - 8.0, 1);
        } else {
            let fill = if hovered {
                [255, 255, 255, 58]
            } else {
                [255, 255, 255, 30]
            };
            self.rect_border(r, fill, r.h * 0.5, [255, 255, 255, 72], 1.0);
            self.text(label, r.cx(), r.y + 7.0, 12.0, 17.0, false, TEXT, r.w - 8.0, 1);
        }
        self.hit(r, action);
    }
}

pub fn local_time_parts() -> (u16, u16, u16, u16, u16) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    (st.wHour, st.wMinute, st.wMonth, st.wDay, st.wDayOfWeek)
}