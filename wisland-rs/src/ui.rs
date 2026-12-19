use crate::anim::*;
use crate::gfx::{GlassParams, Scene, ShapeInstance, TextSpec};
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
            let w = COMPACT_W + 48.0;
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
        self.sw.to(COMPACT_W, 900.0, 0.95);
        self.sh.to(COMPACT_H, 900.0, 0.95);
        self.compact_a.to(1.0, 720.0, 1.0);
        self.content_a.to(0.0, 1500.0, 1.0);
        self.glass_k.to(0.0, 760.0, 0.9);
        self.poke.to(0.0, 520.0, 0.95);
    }

    pub fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.page_t.x = 0.0;
            self.page_t.v = 0.0;
            self.page_t.to(1.0, 560.0, 0.95);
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
    ) {
        let dt = dt.clamp(0.0, 0.05);
        self.cursor = cursor_local;
        self.stash_count = stash_count;
        let active_downloads = downloads.iter().any(|d| d.active);

        // 小箱子保持打开期间的计时：鼠标停在小箱子上时续期，超时后收起
        if self.stash_box_show && self.stash_count == 0 && !self.drag_hover {
            self.dismiss_stash_box();
        }
        if let Some(t) = self.stash_tease_until {
            if now >= t {
                let box_zone = Rect::new(
                    (WIN_W - (COMPACT_W + 46.0)) * 0.5,
                    WIN_H - (COMPACT_H + 80.0) - 8.0,
                    COMPACT_W + 46.0,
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
                        if now.duration_since(t).as_secs_f32() >= 0.11 {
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
                self.sw.to(COMPACT_W + 46.0 * self.box_open.x, 760.0, 0.80);
                self.sh.to(COMPACT_H + 80.0 * self.box_open.x, 540.0, 0.72);
            } else if !self.perp_started {
                // 保持普通胶囊尺寸（收起弹簧已在 begin_collapse 中设置目标）
                if (self.sw.target - COMPACT_W).abs() > 0.1 || (self.sh.target - COMPACT_H).abs() > 0.1 {
                    self.sw.to(COMPACT_W, 900.0, 0.95);
                    self.sh.to(COMPACT_H, 900.0, 0.95);
                }
            }
        }

        // 两段式展开：先沿吸附边铺宽，再纵向长高
        if self.expanded_target && !self.perp_started {
            let along = ((self.sw.x - COMPACT_W) / (PANEL_W - COMPACT_W)).clamp(0.0, 1.0);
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
            || self.expanded_target && !self.perp_started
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
    ) -> Scene {
        // 更新 hover 状态（基于上一帧命中区）
        self.hover_action = self
            .cursor
            .and_then(|(x, y)| self.hit_test(x, y));
        self.hits.clear();

        let mut shapes: Vec<ShapeInstance> = Vec::with_capacity(96);
        let mut texts: Vec<TextSpec> = Vec::with_capacity(48);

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
                if self.box_open.x < 0.25 {
                    CompactMode::Clock
                } else {
                    CompactMode::DragOpen
                }
            } else if stash_box_mode {
                if self.box_open.x < 0.25 {
                    CompactMode::Clock
                } else {
                    CompactMode::StashTease
                }
            } else if downloads.iter().any(|d| d.active) {
                CompactMode::Download
            } else {
                CompactMode::Clock
            };
            self.paint_compact(
                &mut shapes,
                &mut texts,
                &mut compact_hits,
                &body,
                mode,
                compact_alpha,
                now,
                downloads,
                stash,
                scale,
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
                    texts: &mut texts,
                    hits: &mut hits,
                    scale,
                    alpha: reveal,
                    oy: (1.0 - reveal) * 4.0,
                    hover: self.hover_action,
                };
                self.paint_expanded(&mut p, panel, now, downloads, stash, scale);
            }
            self.hits = hits;
        }

        Scene {
            glass,
            shapes,
            texts,
        }
    }

    // ─────────────── 收起态绘制 ───────────────

    fn paint_compact(
        &self,
        shapes: &mut Vec<ShapeInstance>,
        texts: &mut Vec<TextSpec>,
        hits: &mut Vec<(Rect, Action)>,
        body: &Rect,
        mode: CompactMode,
        alpha: f32,
        now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
        scale: f32,
    ) {
        let mut p = Painter {
            shapes,
            texts,
            hits,
            scale,
            alpha,
            oy: 0.0,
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

    // ─────────────── 展开态绘制 ───────────────

    fn paint_expanded(
        &self,
        p: &mut Painter,
        panel: Rect,
        now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
        scale: f32,
    ) {
        let oy = p.oy;
        // 顶部导航栏
        let nav_y = 430.0 + oy;
        // 品牌标识点
        p.rect(Rect::new(156.0, nav_y + 11.0, 10.0, 10.0), ACCENT, 5.0);
        p.text("Wisland", 173.0, nav_y + 7.5, 13.5, 19.0, true, TEXT, 110.0, 0);

        let tabs = [
            (Page::Home, "主页"),
            (Page::Downloads, "下载"),
            (Page::Stash, "暂存"),
            (Page::Settings, "设置"),
        ];
        let tab_w = 64.0;
        let tab_h = 32.0;
        let gap = 4.0;
        let total_w = tabs.len() as f32 * tab_w + (tabs.len() as f32 - 1.0) * gap;
        let start_x = PANEL_X + PANEL_W - 24.0 - total_w;
        for (i, (pg, label)) in tabs.iter().enumerate() {
            let r = Rect::new(start_x + i as f32 * (tab_w + gap), nav_y, tab_w, tab_h);
            let active = self.page == *pg;
            let act = Action::Nav(*pg);
            let hovered = p.hover == Some(act);
            if active {
                p.rect(r, PILL_LIGHT, 16.0);
                p.text(*label, r.cx(), r.y + 7.0, 12.5, 18.0, true, DARK, 60.0, 1);
            } else {
                if hovered {
                    p.rect(r, [255, 255, 255, 34], 16.0);
                }
                p.text(*label, r.cx(), r.y + 7.0, 12.5, 18.0, false, TEXT2, 60.0, 1);
            }
            p.hit(r, act);
            // 状态小圆点
            let dot = match pg {
                Page::Downloads if downloads.iter().any(|d| d.active) => Some(ACCENT),
                Page::Stash if !stash.is_empty() => Some([255, 255, 255, 210]),
                _ => None,
            };
            if let Some(col) = dot {
                p.rect(
                    Rect::new(r.x + r.w - 15.0, r.y + 6.0, 5.0, 5.0),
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

        // 页面内容淡入 & 轻微上移
        let pt = self.page_t.x.clamp(0.0, 1.0);
        let page_alpha = (0.25 + 0.75 * pt) * p.alpha;
        let mut pp = Painter {
            shapes: &mut *p.shapes,
            texts: &mut *p.texts,
            hits: &mut *p.hits,
            scale,
            alpha: page_alpha,
            oy: p.oy + (1.0 - pt) * 4.0,
            hover: p.hover,
        };

        match self.page {
            Page::Home => self.paint_home(&mut pp, now, downloads, stash),
            Page::Downloads => self.paint_downloads(&mut pp, downloads, now),
            Page::Stash => self.paint_stash(&mut pp, stash),
            Page::Settings => self.paint_settings(&mut pp),
        }
        let _ = panel;
    }

    fn paint_home(
        &self,
        p: &mut Painter,
        _now: f64,
        downloads: &[DownloadItem],
        stash: &[crate::model::StashItem],
    ) {
        let oy = p.oy;
        let (hh, mm, mo, day, wd) = local_time_parts();
        p.text(
            format!("{:02}:{:02}", hh, mm),
            166.0,
            478.0 + oy,
            46.0,
            58.0,
            true,
            TEXT,
            240.0,
            0,
        );
        let wd_name = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"]
            .get(wd as usize)
            .unwrap_or(&"周六");
        p.text(
            format!("{}月{}日 {}", mo, day, wd_name),
            168.0,
            537.0 + oy,
            14.0,
            20.0,
            false,
            TEXT2,
            220.0,
            0,
        );
        p.text(
            "Rust 原生 · wgpu 液态玻璃 · 60fps",
            168.0,
            562.0 + oy,
            11.5,
            16.0,
            false,
            TEXT3,
            280.0,
            0,
        );

        // 右侧两张状态卡
        let active_n = downloads.iter().filter(|d| d.active).count();
        let cards = [
            (
                Rect::new(538.0, 484.0 + oy, 188.0, 58.0),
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
                Rect::new(538.0, 552.0 + oy, 188.0, 58.0),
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
            // 右侧小箭头/圆点
            p.rect(
                Rect::new(r.x + r.w - 26.0, r.cy() - 3.0, 6.0, 6.0),
                if hot { ACCENT } else { [255, 255, 255, 70] },
                3.0,
            );
            p.hit(r, act);
        }

        // 底部快捷按钮
        let by = 618.0 + oy;
        let pin_label = if self.pinned { "常驻展开中" } else { "常驻展开" };
        let b1 = Rect::new(166.0, by, 108.0, 30.0);
        p.button(b1, pin_label, Action::TogglePin, self.pinned);
        let b2 = Rect::new(282.0, by, 86.0, 30.0);
        p.button(b2, "立即收起", Action::Collapse, false);
        let b3 = Rect::new(376.0, by, 100.0, 30.0);
        p.button(b3, "退出 Wisland", Action::Quit, false);
        p.text(
            "悬停胶囊展开 · 移开自动收起",
            PANEL_X + PANEL_W - 24.0,
            by + 7.5,
            11.0,
            15.0,
            false,
            TEXT3,
            210.0,
            2,
        );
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